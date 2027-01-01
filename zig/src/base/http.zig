// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The HTTP client, as the Rust version uses ureq: a connection for each call, any status is an answer
//! (http_status_as_error(false)), GET and POST with headers, a time for the whole call, up to 10 redirects
//! (Authorization and Cookie are not sent on), gzip, a limit on the body, and the proxy of the environment
//! (ALL_PROXY, HTTPS_PROXY, HTTP_PROXY, NO_PROXY; through CONNECT). Roots are those given, never the system's.
//!
//!     var ca = try http.bundleFromPem(gpa, io, @import("embed").cacert_pem);   // once; ca.deinit(gpa)
//!     const res = http.send(arena, io, .{
//!         .method = .POST, .url = url, .body = text, .ca = &ca,
//!         .headers = &.{.{ .name = "content-type", .value = "application/json" }},
//!         .timeout = .fromSeconds(10),
//!     }) catch |e| return why.fail(arena, "fetch failed: {s}", .{try http.errorText(arena, e)});
//!     if (res.ok()) use(res.body);   // res.status, res.header("location")
//!
//! `.max_redirects = 0` gives the 3xx itself (ureq). `.sink = &writer` streams the body there instead of `res.body`.
//! The body of a 2xx over `max_body` is error.BodyTooLarge; of another status, it is cut.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const Uri = std.Uri;
const tls = std.crypto.tls;
const Bundle = std.crypto.Certificate.Bundle;
const Head = std.http.Client.Response.Head;
const task = @import("task.zig");

pub const Method = std.http.Method;
pub const Header = std.http.Header;

pub const Request = struct {
    method: Method = .GET,
    url: []const u8,
    headers: []const Header = &.{},
    /// A POST, PUT or PATCH without one sends an empty one.
    body: ?[]const u8 = null,
    /// timeout_global: resolving, connecting, redirects and the body.
    timeout: ?Io.Duration = null,
    max_redirects: u16 = 10,
    /// ureq's read_to_string limit.
    max_body: usize = 10 * 1024 * 1024,
    https_only: bool = false,
    /// Sent unless `headers` has one.
    user_agent: []const u8 = "ureq/3.5.2",
    /// The roots for https (bundleFromPem); only read.
    ca: ?*const Bundle = null,
    sink: ?*Io.Writer = null,
    /// Null: the proxy of the environment. "": none.
    proxy: ?[]const u8 = null,
};

pub const Response = struct {
    status: u16,
    /// The status line and the headers.
    head: []const u8,
    body: []const u8 = "",

    pub fn ok(r: Response) bool {
        return r.status >= 200 and r.status < 300;
    }

    /// The first header of this name (any case).
    pub fn header(r: Response, name: []const u8) ?[]const u8 {
        var it: std.http.HeaderIterator = .init(r.head);
        while (it.next()) |h| if (std.ascii.eqlIgnoreCase(h.name, name)) return h.value;
        return null;
    }

    /// The registered phrase of the status ("Not Found"), "" without one.
    pub fn canonicalReason(r: Response) []const u8 {
        const status: std.http.Status = @fromBackingInt(@intCast(@min(r.status, 999)));
        return status.phrase() orelse "";
    }
};

/// The certificates of a PEM text. Expired and unreadable ones are left out.
pub fn bundleFromPem(gpa: Allocator, io: Io, pem: []const u8) !Bundle {
    var bundle: Bundle = .empty;
    errdefer bundle.deinit(gpa);
    const now = Io.Clock.real.now(io).toSeconds();
    const begin = "-----BEGIN CERTIFICATE-----";
    const end = "-----END CERTIFICATE-----";
    const base64 = std.base64.standard.decoderWithIgnore(" \t\r\n");
    var at: usize = 0;
    while (std.mem.findPos(u8, pem, at, begin)) |from| {
        const start = from + begin.len;
        const stop = std.mem.findPos(u8, pem, start, end) orelse return error.MissingEndCertificateMarker;
        at = stop + end.len;
        const encoded = pem[start..stop];
        const decoded_start: u32 = @intCast(bundle.bytes.items.len);
        try bundle.bytes.ensureUnusedCapacity(gpa, encoded.len / 4 * 3 + 3);
        bundle.bytes.items.len += try base64.decode(bundle.bytes.unusedCapacitySlice(), encoded);
        try bundle.parseCert(gpa, decoded_start, now);
    }
    return bundle;
}

/// errorText for a request to `url`, whose scheme ureq's words name.
pub fn errorTextFor(arena: Allocator, err: anyerror, url: []const u8) Allocator.Error![]const u8 {
    if (err == error.UnknownScheme) {
        const end = std.mem.findScalar(u8, url, ':') orelse url.len;
        return std.fmt.allocPrint(arena, "bad uri: unknown scheme: {s}", .{url[0..end]});
    }
    return errorText(arena, err);
}

/// ureq's words for the errors that are told apart; else the error's name after "io: ".
pub fn errorText(arena: Allocator, err: anyerror) Allocator.Error![]const u8 {
    return switch (err) {
        error.Timeout => "timeout: global",
        error.TooManyRedirects => "too many redirects",
        error.HttpsRequired => "configured for https only",
        error.InvalidUrl => "http: invalid format",
        error.BodyTooLarge => "the response body is larger than request limit",
        // getaddrinfo's failure as Rust's io::Error words it (glibc's words; macOS's differ).
        error.UnknownHostName => if (@import("builtin").os.tag == .macos)
            "io: failed to lookup address information: nodename nor servname provided, or not known"
        else
            "io: failed to lookup address information: Name or service not known",
        error.InvalidAuthority => "http: invalid authority",
        // io::Error's words carry the number of the OS (ureq's "io: …" is them).
        error.ConnectionRefused => std.fmt.comptimePrint("io: Connection refused (os error {d})", .{@intFromEnum(std.posix.E.CONNREFUSED)}),
        error.ConnectionResetByPeer => std.fmt.comptimePrint("io: Connection reset by peer (os error {d})", .{@intFromEnum(std.posix.E.CONNRESET)}),
        else => std.fmt.allocPrint(arena, "io: {t}", .{err}),
    };
}

pub fn send(arena: Allocator, io: Io, request: Request) anyerror!Response {
    if (request.timeout) |t| return task.withTimeout(io, t, sendNow, .{ arena, io, request });
    return sendNow(arena, io, request);
}

/// What one exchange is, after the redirects so far.
const Exchange = struct {
    method: Method,
    uri: Uri,
    headers: []const Header,
    body: ?[]const u8,
};

const Answer = struct {
    response: Response,
    location: ?[]const u8 = null,
};

fn sendNow(arena: Allocator, io: Io, request: Request) anyerror!Response {
    var x: Exchange = .{
        .method = request.method,
        .uri = Uri.parse(request.url) catch return if (unclosedBracket(request.url)) error.InvalidAuthority else error.InvalidUrl,
        .headers = request.headers,
        .body = request.body,
    };
    var redirects: u16 = 0;
    while (true) {
        const protocol = std.http.Client.Protocol.fromUri(x.uri) orelse return error.UnknownScheme;
        if (x.uri.host == null) return error.InvalidUrl;
        if (request.https_only and protocol != .tls) return error.HttpsRequired;
        if (protocol == .tls and request.ca == null) return error.NoCertificates;
        var host_buffer: [Io.net.HostName.max_len]u8 = undefined;
        const host = Io.net.HostName.fromUri(x.uri, &host_buffer) catch return error.InvalidUrl;
        const port: u16 = x.uri.port orelse @as(u16, if (protocol == .tls) 443 else 80);

        // The last redirect allowed has been followed: this answer must not be one.
        const follow = redirects < request.max_redirects;
        const answer = if (try proxyFor(arena, request.proxy, host.bytes)) |proxy|
            try tunneled(arena, io, request, x, proxy, host, port, protocol)
        else
            try direct(arena, io, request, x);
        const status = answer.response.status;
        if (status < 300 or status >= 400 or status == 304) return answer.response;
        if (!follow) {
            if (request.max_redirects == 0) return answer.response;
            return error.TooManyRedirects;
        }
        if (status == 307 or status == 308) {
            // A request with a body is not sent again: the redirect is the answer.
            if (x.method.requestHasBody() or x.method == .DELETE) return answer.response;
        } else if (x.method != .GET and x.method != .HEAD) {
            x.method = .GET;
        }
        x.body = null;
        const location = answer.location orelse return error.HttpRedirectLocationMissing;
        const buffer = try arena.alloc(u8, location.len + 16 * 1024);
        @memcpy(buffer[0..location.len], location);
        var aux: []u8 = buffer;
        x.uri = x.uri.resolveInPlace(location.len, &aux) catch return error.InvalidUrl;
        var kept: std.ArrayList(Header) = .empty;
        for (x.headers) |h| {
            if (named(h.name, "authorization") or named(h.name, "cookie") or named(h.name, "content-length")) continue;
            try kept.append(arena, h);
        }
        x.headers = kept.items;
        redirects += 1;
    }
}

/// An IPv6 address whose bracket is not closed, which http's parser says is an invalid authority.
fn unclosedBracket(url: []const u8) bool {
    const at = std.mem.find(u8, url, "://") orelse return false;
    const rest = url[at + 3 ..];
    const authority = rest[0 .. std.mem.findAny(u8, rest, "/?#") orelse rest.len];
    return std.mem.findScalar(u8, authority, '[') != null and std.mem.findScalar(u8, authority, ']') == null;
}

fn named(a: []const u8, b: []const u8) bool {
    return std.ascii.eqlIgnoreCase(a, b);
}

fn find(headers: []const Header, name: []const u8) ?[]const u8 {
    for (headers) |h| if (named(h.name, name)) return h.value;
    return null;
}

/// Without a proxy: std.http.Client.
fn direct(arena: Allocator, io: Io, request: Request, x: Exchange) !Answer {
    var client: std.http.Client = .{ .allocator = arena, .io = io, .now = Io.Clock.real.now(io) };
    if (request.ca) |ca| client.ca_bundle = ca.*;
    defer {
        // The roots are the caller's.
        client.ca_bundle = .empty;
        client.deinit();
    }

    var headers: std.http.Client.Request.Headers = .{
        .user_agent = .{ .override = request.user_agent },
        .accept_encoding = .{ .override = "gzip" },
    };
    var extra: std.ArrayList(Header) = .empty;
    if (find(x.headers, "accept") == null) try extra.append(arena, .{ .name = "accept", .value = "*/*" });
    for (x.headers) |h| {
        const value: std.http.Client.Request.Headers.Value = .{ .override = h.value };
        if (named(h.name, "host")) {
            headers.host = value;
        } else if (named(h.name, "authorization")) {
            headers.authorization = value;
        } else if (named(h.name, "user-agent")) {
            headers.user_agent = value;
        } else if (named(h.name, "accept-encoding")) {
            headers.accept_encoding = value;
        } else if (named(h.name, "content-type")) {
            headers.content_type = value;
        } else if (named(h.name, "connection")) {
            headers.connection = value;
        } else try extra.append(arena, h);
    }

    var req = try client.request(x.method, x.uri, .{
        .redirect_behavior = .unhandled,
        .headers = headers,
        .extra_headers = extra.items,
    });
    defer {
        // Never read to the end for a connection that is not used again.
        if (req.connection) |c| c.closing = true;
        req.deinit();
    }
    const connection = req.connection.?;
    exchange: {
        if (x.method.requestHasBody()) {
            req.sendBodyComplete(try arena.dupe(u8, x.body orelse @as([]const u8, ""))) catch break :exchange;
        } else {
            req.sendBodiless() catch break :exchange;
        }
        const response = req.receiveHead(&.{}) catch |e| switch (e) {
            error.ReadFailed, error.WriteFailed => break :exchange,
            else => return e,
        };
        const head_bytes = try arena.dupe(u8, response.head.bytes);
        return answerOf(arena, request, x.method, &req.reader, head_bytes) catch |e| switch (e) {
            error.ReadFailed => break :exchange,
            else => return e,
        };
    }
    // What the socket said (error.Canceled among it).
    if (connection.getReadError()) |e| return e;
    if (connection.stream_writer.err) |e| return e;
    return error.ConnectionResetByPeer;
}

/// Reads the body of the answer whose head is `head_bytes`.
fn answerOf(
    arena: Allocator,
    request: Request,
    method: Method,
    reader: *std.http.Reader,
    head_bytes: []const u8,
) !Answer {
    const head = try Head.parse(head_bytes);
    const status: u16 = @backingInt(head.status);
    var answer: Answer = .{
        .response = .{ .status = status, .head = head_bytes },
        .location = head.location,
    };
    if (method == .HEAD or status == 204 or status == 304) return answer;
    // The body of a redirect that is followed is not wanted.
    if (status >= 300 and status < 400 and request.max_redirects != 0) return answer;

    var transfer: [4096]u8 = undefined;
    var decompress: std.http.Decompress = undefined;
    const body = switch (head.content_encoding) {
        .identity => reader.bodyReader(&transfer, head.transfer_encoding, head.content_length),
        .gzip, .deflate => reader.bodyReaderDecompressing(
            &transfer,
            head.transfer_encoding,
            head.content_length,
            head.content_encoding,
            &decompress,
            try arena.alloc(u8, std.compress.flate.max_window_len),
        ),
        else => return error.HttpContentEncodingUnsupported,
    };
    var collected: Io.Writer.Allocating = .init(arena);
    const sink = if (answer.response.ok()) request.sink orelse &collected.writer else &collected.writer;
    var total: usize = 0;
    var chunk: [16 * 1024]u8 = undefined;
    while (true) {
        const n = try body.readSliceShort(&chunk);
        if (n > request.max_body - total) {
            if (answer.response.ok()) return error.BodyTooLarge;
            try sink.writeAll(chunk[0 .. request.max_body - total]);
            break;
        }
        total += n;
        try sink.writeAll(chunk[0..n]);
        if (n < chunk.len) {
            // A connection that closed before all of it came.
            if (head.content_encoding == .identity and head.transfer_encoding == .none) {
                if (head.content_length) |len| if (total < len) return error.ConnectionResetByPeer;
            }
            break;
        }
    }
    answer.response.body = collected.written();
    return answer;
}

const Proxy = struct {
    /// The proxy itself is spoken to over TLS ("https://").
    tls: bool = false,
    host: []const u8,
    port: u16,
    /// "Basic …".
    authorization: ?[]const u8 = null,
};

fn env(name: [:0]const u8) ?[]const u8 {
    return std.mem.span(std.c.getenv(name) orelse return null);
}

/// ureq's NoProxy: "*", "*.x" and ".x" (the names under x), else the name itself.
fn noProxy(list: []const u8, host: []const u8) bool {
    var it = std.mem.splitScalar(u8, list, ',');
    while (it.next()) |entry| {
        if (std.mem.eql(u8, entry, "*")) return true;
        const suffix = if (std.mem.startsWith(u8, entry, "*.")) entry[1..] else entry;
        if (std.mem.startsWith(u8, suffix, ".")) {
            if (std.ascii.endsWithIgnoreCase(host, suffix)) return true;
        } else if (entry.len > 0 and named(entry, host)) return true;
    }
    return false;
}

/// ureq's Proxy: `given`, else the first of the environment's variables that names one it knows. A socks proxy is not
/// spoken to (ureq is built without it): with "socks", "socks4" and "socks5" the connection is made without a proxy,
/// and with "socks4a" and "socks5h", where the proxy would look the name up, no connection is made.
fn proxyFor(arena: Allocator, given: ?[]const u8, host: []const u8) !?Proxy {
    const text = given orelse text: {
        const names = [_][:0]const u8{ "ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy" };
        const found = for (names) |name| {
            if (env(name)) |v| if (try proxyUri(arena, v) != null) break v;
        } else return null;
        if (env("NO_PROXY") orelse env("no_proxy")) |list| if (noProxy(list, host)) return null;
        break :text found;
    };
    const whole = try proxyUri(arena, text) orelse return null;
    for ([_][]const u8{ "socks", "socks4", "socks5" }) |scheme| if (named(whole.scheme, scheme)) return null;
    for ([_][]const u8{ "socks4a", "socks5h" }) |scheme| if (named(whole.scheme, scheme)) return error.ConnectionRefused;
    const secure = named(whole.scheme, "https");
    const raw = whole.host orelse return null;
    var proxy: Proxy = .{ .tls = secure, .host = try raw.toRawMaybeAlloc(arena), .port = whole.port orelse @as(u16, if (secure) 443 else 80) };
    if (whole.user != null or whole.password != null) {
        const user = if (whole.user) |u| try u.toRawMaybeAlloc(arena) else "";
        const password = if (whole.password) |p| try p.toRawMaybeAlloc(arena) else "";
        const pair = try std.fmt.allocPrint(arena, "{s}:{s}", .{ user, password });
        const encoder = std.base64.standard.Encoder;
        const encoded = encoder.encode(try arena.alloc(u8, encoder.calcSize(pair.len)), pair);
        proxy.authorization = try std.fmt.allocPrint(arena, "Basic {s}", .{encoded});
    }
    return proxy;
}

/// The URI of a proxy's text; null when it names none (an empty one, or a scheme no proxy has).
fn proxyUri(arena: Allocator, text: []const u8) Allocator.Error!?Uri {
    if (text.len == 0) return null;
    // Without a scheme it is an http one.
    const full = if (std.mem.find(u8, text, "://") == null) try std.fmt.allocPrint(arena, "http://{s}", .{text}) else text;
    const whole = Uri.parse(full) catch return null;
    for ([_][]const u8{ "http", "https", "socks", "socks4", "socks4a", "socks5", "socks5h" }) |scheme| {
        if (named(whole.scheme, scheme)) return if (whole.host == null) null else whole;
    }
    return null;
}

/// Through a proxy: CONNECT, then TLS (for https) and the request inside the tunnel. std.http.Client is not used here:
/// its tunnel sends an https request without TLS.
fn tunneled(
    arena: Allocator,
    io: Io,
    request: Request,
    x: Exchange,
    proxy: Proxy,
    host: Io.net.HostName,
    port: u16,
    protocol: std.http.Client.Protocol,
) !Answer {
    const proxy_host = try Io.net.HostName.init(proxy.host);
    var stream = try proxy_host.connect(io, proxy.port, .{ .mode = .stream });
    defer stream.close(io);
    const size = tls.Client.min_buffer_len + 64 * 1024;
    var socket_reader = stream.reader(io, try arena.alloc(u8, size));
    var socket_writer = stream.writer(io, try arena.alloc(u8, tls.Client.min_buffer_len));

    return inner(arena, io, request, x, proxy, host, port, protocol, &socket_reader.interface, &socket_writer.interface) catch |e| switch (e) {
        error.ReadFailed => socket_reader.err orelse error.ConnectionResetByPeer,
        error.WriteFailed => socket_writer.err orelse error.ConnectionResetByPeer,
        else => e,
    };
}

fn inner(
    arena: Allocator,
    io: Io,
    request: Request,
    x: Exchange,
    proxy: Proxy,
    host: Io.net.HostName,
    port: u16,
    protocol: std.http.Client.Protocol,
    in: *Io.Reader,
    out: *Io.Writer,
) !Answer {
    var bundle: Bundle = if (request.ca) |ca| ca.* else .empty;
    var lock: Io.RwLock = .init;
    // TLS to the proxy itself: everything after goes inside it.
    var outer: tls.Client = undefined;
    var tunnel_in = in;
    var tunnel_out = out;
    if (proxy.tls) {
        if (request.ca == null) return error.NoCertificates;
        outer = try handshake(arena, io, proxy.host, in, out, &bundle, &lock);
        tunnel_in = &outer.reader;
        tunnel_out = &outer.writer;
    }
    // In an URL, an IPv6 address has brackets.
    const bracket = std.mem.findScalar(u8, host.bytes, ':') != null and host.bytes[0] != '[';
    const authority = try std.fmt.allocPrint(arena, "{s}{s}{s}", .{ if (bracket) "[" else "", host.bytes, if (bracket) "]" else "" });
    try tunnel_out.print("CONNECT {s}:{d} HTTP/1.1\r\nhost: {s}:{d}\r\nuser-agent: {s}\r\n", .{ authority, port, authority, port, request.user_agent });
    if (proxy.authorization) |a| try tunnel_out.print("proxy-authorization: {s}\r\n", .{a});
    try tunnel_out.writeAll("\r\n");
    try tunnel_out.flush();
    if (proxy.tls) try out.flush();
    var connect: std.http.Reader = .{ .in = tunnel_in, .state = .ready, .interface = undefined, .max_head_len = 64 * 1024, .side = .response };
    const connected = try Head.parse(try connect.receiveHead());
    if (connected.status != .ok) return error.ProxyConnectFailed;

    var client: tls.Client = undefined;
    var plain_in = tunnel_in;
    var plain_out = tunnel_out;
    if (protocol == .tls) {
        client = try handshake(arena, io, host.bytes, tunnel_in, tunnel_out, &bundle, &lock);
        plain_in = &client.reader;
        plain_out = &client.writer;
    }

    const w = plain_out;
    try w.print("{t} ", .{x.method});
    try x.uri.writeToStream(w, .{ .path = true, .query = true });
    try w.writeAll(" HTTP/1.1\r\n");
    if (find(x.headers, "host") == null) {
        if (port == @as(u16, if (protocol == .tls) 443 else 80)) {
            try w.print("host: {s}\r\n", .{authority});
        } else try w.print("host: {s}:{d}\r\n", .{ authority, port });
    }
    if (find(x.headers, "user-agent") == null) try w.print("user-agent: {s}\r\n", .{request.user_agent});
    if (find(x.headers, "accept") == null) try w.writeAll("accept: */*\r\n");
    if (find(x.headers, "accept-encoding") == null) try w.writeAll("accept-encoding: gzip\r\n");
    for (x.headers) |h| try w.print("{s}: {s}\r\n", .{ h.name, h.value });
    if (x.method.requestHasBody()) try w.print("content-length: {d}\r\n", .{if (x.body) |b| b.len else 0});
    try w.writeAll("\r\n");
    if (x.method.requestHasBody()) if (x.body) |b| try w.writeAll(b);
    try w.flush();
    if (protocol == .tls) try tunnel_out.flush();
    if (proxy.tls) try out.flush();

    var reader: std.http.Reader = .{ .in = plain_in, .state = .ready, .interface = undefined, .max_head_len = 64 * 1024, .side = .response };
    while (true) {
        const head_bytes = try arena.dupe(u8, try reader.receiveHead());
        if ((try Head.parse(head_bytes)).status == .@"continue") {
            reader.state = .ready;
            continue;
        }
        return answerOf(arena, request, x.method, &reader, head_bytes);
    }
}

/// A TLS connection to `host` over `in` and `out`.
fn handshake(
    arena: Allocator,
    io: Io,
    host: []const u8,
    in: *Io.Reader,
    out: *Io.Writer,
    bundle: *Bundle,
    lock: *Io.RwLock,
) !tls.Client {
    var entropy: [tls.Client.Options.entropy_len]u8 = undefined;
    io.random(&entropy);
    return tls.Client.init(in, out, .{
        .host = .{ .explicit = host },
        .ca = .{ .bundle = .{ .gpa = arena, .io = io, .lock = lock, .bundle = bundle } },
        .read_buffer = try arena.alloc(u8, tls.Client.min_buffer_len + 64 * 1024),
        .write_buffer = try arena.alloc(u8, tls.Client.min_buffer_len),
        .entropy = &entropy,
        .realtime_now = Io.Clock.real.now(io),
        // The content length tells a cut answer.
        .allow_truncation_attacks = true,
    });
}

const testing = std.testing;

/// A server for the tests: answers by the path, and records nothing it is not asked for.
const Server = struct {
    listener: Io.net.Server,
    group: Io.Group = .init,

    fn start(s: *Server, io: Io) !void {
        var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
        s.* = .{ .listener = try address.listen(io, .{}) };
        try s.group.concurrent(io, accept, .{ s, io });
    }

    fn stop(s: *Server, io: Io) void {
        s.group.cancel(io);
        s.listener.deinit(io);
    }

    fn url(s: *Server, arena: Allocator, path: []const u8) ![]const u8 {
        return std.fmt.allocPrint(arena, "http://127.0.0.1:{d}{s}", .{ s.listener.socket.address.getPort(), path });
    }

    fn accept(s: *Server, io: Io) Io.Cancelable!void {
        while (true) {
            const stream = s.listener.accept(io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            s.group.concurrent(io, serve, .{ io, stream }) catch stream.close(io);
        }
    }

    fn serve(io: Io, stream: Io.net.Stream) Io.Cancelable!void {
        defer stream.close(io);
        handle(io, stream) catch |e| if (e == error.Canceled) return error.Canceled;
    }

    fn handle(io: Io, stream: Io.net.Stream) !void {
        var in_buffer: [8192]u8 = undefined;
        var out_buffer: [1024]u8 = undefined;
        var in = stream.reader(io, &in_buffer);
        var out = stream.writer(io, &out_buffer);
        var server: std.http.Server = .init(&in.interface, &out.interface);
        var req = try server.receiveHead();
        const path = req.head.target;
        const method = req.head.method;

        var seen: [2048]u8 = undefined;
        var said: Io.Writer = .fixed(&seen);
        try said.print("{t} {s}\n", .{ method, path });
        var it = req.iterateHeaders();
        while (it.next()) |h| {
            if (named(h.name, "host") or named(h.name, "connection")) continue;
            try said.print("{s}: {s}\n", .{ h.name, h.value });
        }
        if (method.requestHasBody()) {
            var body_buffer: [256]u8 = undefined;
            const body = req.readerExpectNone(&body_buffer);
            _ = try body.streamRemaining(&said);
        }

        if (std.mem.eql(u8, path, "/echo")) {
            try req.respond(said.buffered(), .{ .keep_alive = false, .extra_headers = &.{.{ .name = "X-Seen", .value = "yes" }} });
        } else if (std.mem.eql(u8, path, "/missing")) {
            try req.respond("no such thing", .{ .keep_alive = false, .status = .not_found });
        } else if (std.mem.startsWith(u8, path, "/redirect")) {
            const status: std.http.Status = if (std.mem.endsWith(u8, path, "307")) .temporary_redirect else .found;
            try req.respond("moved", .{ .keep_alive = false, .status = status, .extra_headers = &.{.{ .name = "location", .value = "/echo" }} });
        } else if (std.mem.eql(u8, path, "/loop")) {
            try req.respond("", .{ .keep_alive = false, .status = .found, .extra_headers = &.{.{ .name = "location", .value = "loop" }} });
        } else if (std.mem.eql(u8, path, "/gzip")) {
            // "hello gzip\n", gzip.
            const data = "\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff\xcb\x48\xcd\xc9\xc9\x57\x48\xaf\xca\x2c\xe0\x02\x00" ++
                "\x44\xbd\x05\xc7\x0b\x00\x00\x00";
            try req.respond(data, .{ .keep_alive = false, .extra_headers = &.{.{ .name = "content-encoding", .value = "gzip" }} });
        } else if (std.mem.eql(u8, path, "/chunked")) {
            try out.interface.writeAll("HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n");
            try out.interface.flush();
        } else if (std.mem.eql(u8, path, "/close")) {
            try out.interface.writeAll("HTTP/1.1 200 OK\r\nconnection: close\r\n\r\nuntil the end");
            try out.interface.flush();
        } else if (std.mem.eql(u8, path, "/short")) {
            try out.interface.writeAll("HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nabc");
            try out.interface.flush();
        } else if (std.mem.eql(u8, path, "/slow")) {
            try io.sleep(.fromSeconds(30), .awake);
        }
    }
};

fn get(arena: Allocator, s: *Server, path: []const u8) !Response {
    return send(arena, testing.io, .{ .url = try s.url(arena, path), .proxy = "" });
}

test "get, post, headers and status" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: Server = undefined;
    try s.start(io);
    defer s.stop(io);

    var r = try get(a, &s, "/echo");
    try testing.expect(r.ok());
    try testing.expectEqualStrings("yes", r.header("x-seen").?);
    try testing.expectEqualStrings("GET /echo\nuser-agent: ureq/3.5.2\naccept-encoding: gzip\naccept: */*\n", r.body);

    r = try send(a, io, .{
        .method = .POST,
        .url = try s.url(a, "/echo"),
        .proxy = "",
        .body = "{\"a\":1}",
        .user_agent = "gasho-daemon/1",
        .headers = &.{ .{ .name = "content-type", .value = "application/json" }, .{ .name = "Authorization", .value = "Bearer t" } },
        .timeout = .fromSeconds(10),
    });
    try testing.expect(std.mem.startsWith(u8, r.body, "POST /echo\n"));
    for ([_][]const u8{ "authorization: Bearer t\n", "content-type: application/json\n", "content-length: 7\n", "user-agent: gasho-daemon/1\n" }) |line| {
        try testing.expect(std.ascii.findIgnoreCase(r.body, line) != null);
    }
    try testing.expect(std.mem.endsWith(u8, r.body, "{\"a\":1}"));

    r = try get(a, &s, "/missing");
    try testing.expectEqual(@as(u16, 404), r.status);
    try testing.expectEqualStrings("no such thing", r.body);
    try testing.expectEqualStrings("Not Found", r.canonicalReason());

    try testing.expectEqualStrings("hello gzip\n", (try get(a, &s, "/gzip")).body);
    try testing.expectEqualStrings("abcde", (try get(a, &s, "/chunked")).body);
    try testing.expectEqualStrings("until the end", (try get(a, &s, "/close")).body);
    try testing.expectError(error.ConnectionResetByPeer, get(a, &s, "/short"));
}

test "redirects" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: Server = undefined;
    try s.start(io);
    defer s.stop(io);
    const auth: []const Header = &.{.{ .name = "authorization", .value = "token x" }};

    var r = try send(a, io, .{ .method = .POST, .url = try s.url(a, "/redirect"), .body = "b", .headers = auth, .proxy = "" });
    try testing.expectEqual(@as(u16, 200), r.status);
    try testing.expect(std.mem.startsWith(u8, r.body, "GET /echo\n"));
    try testing.expect(std.mem.find(u8, r.body, "token") == null);

    r = try send(a, io, .{ .url = try s.url(a, "/redirect"), .max_redirects = 0, .proxy = "" });
    try testing.expectEqual(@as(u16, 302), r.status);
    try testing.expectEqualStrings("/echo", r.header("location").?);
    try testing.expectEqualStrings("moved", r.body);

    r = try send(a, io, .{ .method = .POST, .url = try s.url(a, "/redirect307"), .body = "b", .proxy = "" });
    try testing.expectEqual(@as(u16, 307), r.status);

    try testing.expectError(error.TooManyRedirects, get(a, &s, "/loop"));
}

test "limits, time, sink and refusals" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: Server = undefined;
    try s.start(io);
    defer s.stop(io);

    try testing.expectError(error.BodyTooLarge, send(a, io, .{ .url = try s.url(a, "/chunked"), .max_body = 4, .proxy = "" }));
    try testing.expectEqualStrings("no s", (try send(a, io, .{ .url = try s.url(a, "/missing"), .max_body = 4, .proxy = "" })).body);
    var sink: Io.Writer.Allocating = .init(a);
    const r = try send(a, io, .{ .url = try s.url(a, "/chunked"), .sink = &sink.writer, .proxy = "" });
    try testing.expectEqualStrings("", r.body);
    try testing.expectEqualStrings("abcde", sink.written());

    const start = Io.Clock.awake.now(io);
    try testing.expectError(error.Timeout, send(a, io, .{ .url = try s.url(a, "/slow"), .timeout = .fromMilliseconds(100), .proxy = "" }));
    try testing.expect(start.untilNow(io, .awake).toSeconds() < 10);

    try testing.expectError(error.HttpsRequired, send(a, io, .{ .url = try s.url(a, "/echo"), .https_only = true }));
    try testing.expectError(error.NoCertificates, send(a, io, .{ .url = "https://127.0.0.1:1/" }));
    try testing.expectError(error.UnknownScheme, send(a, io, .{ .url = "ftp://x/" }));
    try testing.expectEqualStrings("bad uri: unknown scheme: ftp", try errorTextFor(a, error.UnknownScheme, "ftp://x/"));
    try testing.expectError(error.ConnectionRefused, send(a, io, .{ .url = "http://127.0.0.1:1/", .proxy = "" }));
}

/// A proxy that takes one CONNECT, answers 200, keeps the first bytes sent into the tunnel, and answers as `reply`.
fn fakeProxy(io: Io, listener: *Io.net.Server, kept: *std.ArrayList(u8), arena: Allocator, reply: []const u8) !void {
    const stream = try listener.accept(io);
    defer stream.close(io);
    var in_buffer: [4096]u8 = undefined;
    var out_buffer: [1024]u8 = undefined;
    var in = stream.reader(io, &in_buffer);
    var out = stream.writer(io, &out_buffer);
    for (0..2) |part| {
        var tail: usize = 0;
        while (tail < 4) {
            const byte = try in.interface.takeByte();
            try kept.append(arena, byte);
            tail = if (byte == "\r\n\r\n"[tail]) tail + 1 else if (byte == '\r') 1 else 0;
            // A TLS record is not a request: its first bytes are enough.
            if (part == 1 and kept.items[kept.items.len - 1] == 0x16) return;
        }
        try out.interface.writeAll(if (part == 0) "HTTP/1.1 200 Connection established\r\n\r\n" else reply);
        try out.interface.flush();
    }
}

test "through a proxy: CONNECT, and TLS inside it for https" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    const proxy = try std.fmt.allocPrint(a, "http://u:p%40@127.0.0.1:{d}", .{listener.socket.address.getPort()});

    var proxy_arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer proxy_arena.deinit();
    var kept: std.ArrayList(u8) = .empty;
    var serving = try io.concurrent(fakeProxy, .{ io, &listener, &kept, proxy_arena.allocator(), "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok" });
    const r = try send(a, io, .{ .url = "http://example.invalid/p?q=1", .proxy = proxy });
    try serving.await(io);
    try testing.expectEqualStrings("ok", r.body);
    try testing.expect(std.mem.startsWith(u8, kept.items, "CONNECT example.invalid:80 HTTP/1.1\r\n"));
    try testing.expect(std.mem.find(u8, kept.items, "proxy-authorization: Basic dTpwQA==\r\n") != null);
    try testing.expect(std.mem.find(u8, kept.items, "GET /p?q=1 HTTP/1.1\r\nhost: example.invalid\r\n") != null);

    kept.clearRetainingCapacity();
    serving = try io.concurrent(fakeProxy, .{ io, &listener, &kept, proxy_arena.allocator(), "" });
    const ca: Bundle = .empty;
    try testing.expect(std.meta.isError(send(a, io, .{ .url = "https://example.invalid/", .proxy = proxy, .ca = &ca, .headers = &.{.{ .name = "authorization", .value = "secret" }} })));
    try serving.await(io);
    // What follows CONNECT is a TLS handshake, not the request.
    const after = kept.items[std.mem.find(u8, kept.items, "\r\n\r\n").? + 4 ..];
    try testing.expectEqualStrings("\x16", after);
}

fn firstByte(io: Io, listener: *Io.net.Server, kept: *std.ArrayList(u8), arena: Allocator) !void {
    const stream = try listener.accept(io);
    defer stream.close(io);
    var in_buffer: [4096]u8 = undefined;
    var in = stream.reader(io, &in_buffer);
    try kept.append(arena, try in.interface.takeByte());
}

test "an https proxy is spoken to over TLS, and a socks one is not spoken to" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var listener = try address.listen(io, .{});
    defer listener.deinit(io);
    const port = listener.socket.address.getPort();

    var kept: std.ArrayList(u8) = .empty;
    var serving = try io.concurrent(firstByte, .{ io, &listener, &kept, a });
    const ca: Bundle = .empty;
    const proxy = try std.fmt.allocPrint(a, "https://127.0.0.1:{d}", .{port});
    try testing.expect(std.meta.isError(send(a, io, .{ .url = "http://example.invalid/", .proxy = proxy, .ca = &ca })));
    try serving.await(io);
    try testing.expectEqualStrings("\x16", kept.items);

    for ([_][]const u8{ "socks", "socks4", "SOCKS5" }) |scheme| {
        try testing.expectEqual(null, try proxyFor(a, try std.fmt.allocPrint(a, "{s}://127.0.0.1:1", .{scheme}), "x"));
    }
    for ([_][]const u8{ "socks4a", "socks5h" }) |scheme| {
        try testing.expectError(error.ConnectionRefused, proxyFor(a, try std.fmt.allocPrint(a, "{s}://127.0.0.1:1", .{scheme}), "x"));
    }
    try testing.expectEqual(null, try proxyFor(a, "ftp://127.0.0.1:1", "x"));
    const plain = (try proxyFor(a, "proxy.example:8080", "x")).?;
    try testing.expect(!plain.tls and plain.port == 8080);
    try testing.expectEqualStrings("proxy.example", plain.host);
}

test "no_proxy and roots" {
    try testing.expect(noProxy("localhost,*.a.example,.b.example", "LOCALHOST"));
    try testing.expect(noProxy("localhost,*.a.example,.b.example", "x.a.example"));
    try testing.expect(noProxy("localhost,*.a.example,.b.example", "x.b.example"));
    try testing.expect(!noProxy("localhost,*.a.example,.b.example", "b.example"));
    try testing.expect(noProxy("*", "x"));
    var bundle = try bundleFromPem(testing.allocator, testing.io, "");
    bundle.deinit(testing.allocator);
}
