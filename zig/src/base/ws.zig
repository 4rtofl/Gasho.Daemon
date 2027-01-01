// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A WebSocket client (RFC 6455), ws:// and wss://, as tokio-tungstenite is used by gasho-daemon. The certificate is
//! checked against the CA bundle given (Mozilla's, embedded: the system's are not read).
//!
//! One task may read while another writes (`send` takes the write lock, as the reader's answer to a ping does). A
//! canceled read or write returns an error; the connection is closed and thrown away then.
//!
//!     var conn = try ws.Connection.open(gpa, io, "wss://host/daemon", &bundle);
//!     defer conn.close();
//!     try conn.send(.text, "{}");
//!     while (true) {
//!         const m = try conn.read(arena); // text, binary or close (ping and pong are handled)
//!         ...
//!     }

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const tls = std.crypto.tls;

/// tungstenite's limits: the most of one frame and of one message.
pub const max_frame = 16 << 20;
pub const max_message = 64 << 20;

pub const Opcode = enum(u4) { continuation = 0, text = 1, binary = 2, close = 8, ping = 9, pong = 10, _ };

pub const Message = union(enum) {
    text: []const u8,
    binary: []const u8,
    /// The server closes: its code and reason (null when the frame has none).
    close: ?struct { code: u16, reason: []const u8 },
};

pub const OpenError = error{
    BadUrl,
    ConnectFailed,
    TlsFailed,
    /// The answer to the upgrade is not "101 Switching Protocols" with the right accept key.
    UpgradeRefused,
    OutOfMemory,
    Canceled,
};

const tls_buffer = tls.Client.min_buffer_len;

pub const Connection = struct {
    gpa: Allocator,
    io: Io,
    stream: Io.net.Stream,
    stream_reader: Io.net.Stream.Reader,
    stream_writer: Io.net.Stream.Writer,
    tls_client: ?*tls.Client = null,
    ca_lock: Io.RwLock = .init,
    write_lock: Io.Mutex = .init,
    /// The buffers of the stream and of TLS, one allocation.
    buffers: []u8,
    closed: bool = false,

    fn input(c: *Connection) *Io.Reader {
        return if (c.tls_client) |t| &t.reader else &c.stream_reader.interface;
    }

    fn output(c: *Connection) *Io.Writer {
        return if (c.tls_client) |t| &t.writer else &c.stream_writer.interface;
    }

    fn flush(c: *Connection) Io.Writer.Error!void {
        try c.output().flush();
        if (c.tls_client != null) try c.stream_writer.interface.flush();
    }

    /// Connects and upgrades. The connection is heap-allocated: it holds the buffers its reader and writer point to.
    pub fn open(gpa: Allocator, io: Io, url: []const u8, bundle: *std.crypto.Certificate.Bundle) OpenError!*Connection {
        const uri = std.Uri.parse(url) catch return error.BadUrl;
        const secure = if (std.ascii.eqlIgnoreCase(uri.scheme, "wss"))
            true
        else if (std.ascii.eqlIgnoreCase(uri.scheme, "ws"))
            false
        else
            return error.BadUrl;
        var host_buf: [256]u8 = undefined;
        const host_component = uri.host orelse return error.BadUrl;
        const raw_host = host_component.toRaw(&host_buf) catch return error.BadUrl;
        // [::1] is written with brackets in a URL.
        const host = std.mem.trim(u8, raw_host, "[]");
        const port: u16 = uri.port orelse if (secure) 443 else 80;

        const stream = connectTcp(io, host, port) catch |err| switch (err) {
            error.Canceled => return error.Canceled,
            else => return error.ConnectFailed,
        };
        errdefer stream.close(io);

        const c = try gpa.create(Connection);
        errdefer gpa.destroy(c);
        const count: usize = if (secure) 4 else 2;
        const buffers = try gpa.alloc(u8, count * tls_buffer);
        errdefer gpa.free(buffers);
        c.* = .{
            .gpa = gpa,
            .io = io,
            .stream = stream,
            .stream_reader = stream.reader(io, buffers[0..tls_buffer]),
            .stream_writer = stream.writer(io, buffers[tls_buffer..][0..tls_buffer]),
            .buffers = buffers,
        };
        if (secure) {
            const t = try gpa.create(tls.Client);
            errdefer gpa.destroy(t);
            var entropy: [tls.Client.Options.entropy_len]u8 = undefined;
            io.randomSecure(&entropy) catch return error.TlsFailed;
            t.* = tls.Client.init(&c.stream_reader.interface, &c.stream_writer.interface, .{
                .host = .{ .explicit = host },
                .ca = .{ .bundle = .{ .gpa = gpa, .io = io, .lock = &c.ca_lock, .bundle = bundle } },
                .read_buffer = buffers[2 * tls_buffer ..][0..tls_buffer],
                .write_buffer = buffers[3 * tls_buffer ..][0..tls_buffer],
                .entropy = &entropy,
                .realtime_now = Io.Clock.real.now(io),
            }) catch return if (c.stream_reader.err) |e| switch (e) {
                error.Canceled => error.Canceled,
                else => error.TlsFailed,
            } else error.TlsFailed;
            c.tls_client = t;
        }
        errdefer if (c.tls_client) |t| gpa.destroy(t);
        try c.upgrade(uri, raw_host, port, secure);
        return c;
    }

    /// Upgrades over a Unix socket (Codex's app-server), as `client_async("ws://localhost/", stream)`, on a stream
    /// already connected to it. The stream is this connection's, closed also when this fails.
    pub fn openStream(gpa: Allocator, io: Io, stream: Io.net.Stream) OpenError!*Connection {
        errdefer stream.close(io);
        const c = try gpa.create(Connection);
        errdefer gpa.destroy(c);
        const buffers = try gpa.alloc(u8, 2 * tls_buffer);
        errdefer gpa.free(buffers);
        c.* = .{
            .gpa = gpa,
            .io = io,
            .stream = stream,
            .stream_reader = stream.reader(io, buffers[0..tls_buffer]),
            .stream_writer = stream.writer(io, buffers[tls_buffer..][0..tls_buffer]),
            .buffers = buffers,
        };
        const uri = std.Uri.parse("ws://localhost/") catch unreachable;
        try c.upgrade(uri, "localhost", 80, false);
        return c;
    }

    /// Ends both directions: a read under way ends with error.Closed.
    pub fn shutdown(c: *Connection) void {
        c.stream.shutdown(c.io, .both) catch {};
    }

    fn connectTcp(io: Io, host: []const u8, port: u16) !Io.net.Stream {
        if (Io.net.IpAddress.parse(host, port)) |address| {
            return address.connect(io, .{ .mode = .stream });
        } else |_| {}
        const name = try Io.net.HostName.init(host);
        return name.connect(io, port, .{ .mode = .stream });
    }

    fn upgrade(c: *Connection, uri: std.Uri, host: []const u8, port: u16, secure: bool) OpenError!void {
        var key_bytes: [16]u8 = undefined;
        c.io.random(&key_bytes);
        var key: [24]u8 = undefined;
        _ = std.base64.standard.Encoder.encode(&key, &key_bytes);
        const w = c.output();
        const path: []const u8 = switch (uri.path) {
            .raw, .percent_encoded => |p| if (p.len == 0) "/" else p,
        };
        const default_port: u16 = if (secure) 443 else 80;
        write: {
            w.print("GET {s}", .{path}) catch break :write;
            if (uri.query) |q| switch (q) {
                .raw, .percent_encoded => |s| w.print("?{s}", .{s}) catch break :write,
            };
            w.print(" HTTP/1.1\r\nHost: {s}", .{host}) catch break :write;
            if (port != default_port) w.print(":{d}", .{port}) catch break :write;
            w.print("\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {s}\r\n\r\n", .{&key}) catch break :write;
            c.flush() catch break :write;
            const r = c.input();
            var sha = std.crypto.hash.Sha1.init(.{});
            sha.update(&key);
            sha.update("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            var digest: [20]u8 = undefined;
            sha.final(&digest);
            var accept: [28]u8 = undefined;
            _ = std.base64.standard.Encoder.encode(&accept, &digest);
            const status = r.takeDelimiterInclusive('\n') catch break :write;
            if (!std.mem.startsWith(u8, status, "HTTP/1.1 101")) return error.UpgradeRefused;
            var accepted = false;
            var lines: usize = 0;
            while (lines < 128) : (lines += 1) {
                const line = r.takeDelimiterInclusive('\n') catch break :write;
                const header = std.mem.trimEnd(u8, line, "\r\n");
                if (header.len == 0) {
                    if (!accepted) return error.UpgradeRefused;
                    return;
                }
                const colon = std.mem.indexOfScalar(u8, header, ':') orelse continue;
                const value = std.mem.trim(u8, header[colon + 1 ..], " \t");
                if (std.ascii.eqlIgnoreCase(header[0..colon], "sec-websocket-accept"))
                    accepted = std.mem.eql(u8, value, &accept);
            }
            return error.UpgradeRefused;
        }
        if (c.stream_reader.err) |e| if (e == error.Canceled) return error.Canceled;
        if (c.stream_writer.err) |e| if (e == error.Canceled) return error.Canceled;
        return error.ConnectFailed;
    }

    /// Frees it, closing the socket (no close frame is sent; gasho-daemon drops connections the same way).
    pub fn close(c: *Connection) void {
        const io = c.io;
        const gpa = c.gpa;
        c.stream.close(io);
        if (c.tls_client) |t| gpa.destroy(t);
        gpa.free(c.buffers);
        gpa.destroy(c);
    }

    pub const IoError = error{ Closed, Canceled, Protocol, OutOfMemory };

    fn readError(c: *Connection) IoError {
        if (c.stream_reader.err) |e| if (e == error.Canceled) return error.Canceled;
        return error.Closed;
    }

    fn writeError(c: *Connection) IoError {
        if (c.stream_writer.err) |e| if (e == error.Canceled) return error.Canceled;
        return error.Closed;
    }

    /// Sends one message as one frame, masked as a client's must be.
    pub fn send(c: *Connection, opcode: Opcode, payload: []const u8) IoError!void {
        c.write_lock.lock(c.io) catch return error.Canceled;
        defer c.write_lock.unlock(c.io);
        var header: [14]u8 = undefined;
        var n: usize = 2;
        header[0] = 0x80 | @as(u8, @backingInt(opcode));
        if (payload.len < 126) {
            header[1] = 0x80 | @as(u8, @intCast(payload.len));
        } else if (payload.len <= 0xffff) {
            header[1] = 0x80 | 126;
            std.mem.writeInt(u16, header[2..4], @intCast(payload.len), .big);
            n = 4;
        } else {
            header[1] = 0x80 | 127;
            std.mem.writeInt(u64, header[2..10], payload.len, .big);
            n = 10;
        }
        var mask: [4]u8 = undefined;
        c.io.random(&mask);
        @memcpy(header[n..][0..4], &mask);
        n += 4;
        const w = c.output();
        w.writeAll(header[0..n]) catch return c.writeError();
        var chunk: [4096]u8 = undefined;
        var at: usize = 0;
        while (at < payload.len) {
            const len = @min(chunk.len, payload.len - at);
            for (chunk[0..len], payload[at..][0..len], 0..) |*out, byte, i| out.* = byte ^ mask[(at + i) & 3];
            w.writeAll(chunk[0..len]) catch return c.writeError();
            at += len;
        }
        c.flush() catch return c.writeError();
    }

    /// The next message, in `arena`. A ping is answered, and both it and a pong are passed over (returned as null,
    /// so that the caller can tell that something came).
    pub fn read(c: *Connection, arena: Allocator) IoError!?Message {
        const r = c.input();
        var assembled: std.ArrayList(u8) = .empty;
        var kind: ?Opcode = null;
        while (true) {
            const head = r.takeArray(2) catch return c.readError();
            const fin = head[0] & 0x80 != 0;
            const opcode: Opcode = @fromBackingInt(@intCast(@as(u4, @truncate(head[0]))));
            const masked = head[1] & 0x80 != 0;
            if (head[0] & 0x70 != 0 or masked) return error.Protocol;
            // Of the 7 bits only: a 16-bit length of 127 is a length, not the mark of a 64-bit one.
            const short = head[1] & 0x7f;
            const len: u64 = switch (short) {
                126 => r.takeInt(u16, .big) catch return c.readError(),
                127 => r.takeInt(u64, .big) catch return c.readError(),
                else => short,
            };
            if (len > max_frame or assembled.items.len + len > max_message) return error.Protocol;
            const control = @backingInt(opcode) >= 8;
            if (control and (len > 125 or !fin)) return error.Protocol;
            const start = assembled.items.len;
            const into = if (control) try arena.alloc(u8, @intCast(len)) else blk: {
                try assembled.resize(arena, start + @as(usize, @intCast(len)));
                break :blk assembled.items[start..];
            };
            r.readSliceAll(into) catch return c.readError();
            switch (opcode) {
                .ping => {
                    try c.send(.pong, into);
                    if (kind == null) return null;
                },
                .pong => if (kind == null) return null,
                .close => {
                    if (into.len < 2) return .{ .close = null };
                    return .{ .close = .{ .code = std.mem.readInt(u16, into[0..2], .big), .reason = into[2..] } };
                },
                .text, .binary => {
                    if (kind != null) return error.Protocol;
                    kind = opcode;
                },
                .continuation => if (kind == null) return error.Protocol,
                else => return error.Protocol,
            }
            if (fin and !control) {
                if (kind == .text) {
                    if (!std.unicode.utf8ValidateSlice(assembled.items)) return error.Protocol;
                    return .{ .text = assembled.items };
                }
                return .{ .binary = assembled.items };
            }
        }
    }
};

// ---- tests ----------------------------------------------------------------------------------------------------------

const TestServer = struct {
    fn serve(io: Io, server: *Io.net.Server) !void {
        var stream = try server.accept(io);
        defer stream.close(io);
        var rb: [8192]u8 = undefined;
        var wb: [8192]u8 = undefined;
        var r = stream.reader(io, &rb);
        var w = stream.writer(io, &wb);
        var http = std.http.Server.init(&r.interface, &w.interface);
        var request = try http.receiveHead();
        const upgrade_to = request.upgradeRequested();
        var socket = try request.respondWebSocket(.{ .key = upgrade_to.websocket.? });
        try socket.flush();
        const got = try socket.readSmallMessage();
        try socket.writeMessage(got.data, .text);
        try socket.writeMessage("ping me", .ping);
        try socket.flush();
        // std's server passes over pongs: read the client's frame (2 bytes, the mask, the payload) by hand.
        const head = try r.interface.takeArray(6);
        const payload = try r.interface.take(head[1] & 0x7f);
        var unmasked: [125]u8 = undefined;
        for (payload, 0..) |b, i| unmasked[i] = b ^ head[2 + (i & 3)];
        try socket.writeMessage(if (head[0] == 0x8a) unmasked[0..payload.len] else "not a pong", .text);
        try socket.writeMessage(&.{ 0x0f, 0xa1, 'n', 'o' }, .connection_close);
        try socket.flush();
    }
};

test "a message goes out masked and comes back, a ping is answered, the close code is told" {
    const io = std.testing.io;
    const gpa = std.testing.allocator;
    const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    var served = try io.concurrent(TestServer.serve, .{ io, &server });
    defer served.cancel(io) catch {};
    var url_buf: [64]u8 = undefined;
    const url = try std.fmt.bufPrint(&url_buf, "ws://127.0.0.1:{d}/daemon", .{server.socket.address.getPort()});
    var bundle: std.crypto.Certificate.Bundle = .empty;
    defer bundle.deinit(gpa);
    const c = try Connection.open(gpa, io, url, &bundle);
    defer c.close();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    const a = arena.allocator();
    try c.send(.text, "hello");
    try std.testing.expectEqualStrings("hello", (try c.read(a)).?.text);
    try std.testing.expectEqual(@as(?Message, null), try c.read(a));
    try std.testing.expectEqualStrings("ping me", (try c.read(a)).?.text);
    const close = (try c.read(a)).?.close.?;
    try std.testing.expectEqual(@as(u16, 4001), close.code);
    try std.testing.expectEqualStrings("no", close.reason);
}

const LengthServer = struct {
    const lengths = [_]usize{ 125, 126, 127, 128 };

    fn serve(io: Io, server: *Io.net.Server) !void {
        var stream = try server.accept(io);
        defer stream.close(io);
        var rb: [8192]u8 = undefined;
        var wb: [8192]u8 = undefined;
        var r = stream.reader(io, &rb);
        var w = stream.writer(io, &wb);
        var http = std.http.Server.init(&r.interface, &w.interface);
        var request = try http.receiveHead();
        var socket = try request.respondWebSocket(.{ .key = request.upgradeRequested().websocket.? });
        const text: [128]u8 = @splat('a');
        for (lengths) |n| try socket.writeMessage(text[0..n], .text);
        try socket.flush();
    }
};

test "a 16-bit length of 127 is not read as the mark of a 64-bit length" {
    const io = std.testing.io;
    const gpa = std.testing.allocator;
    const address = try Io.net.IpAddress.parse("127.0.0.1", 0);
    var server = try address.listen(io, .{});
    defer server.deinit(io);
    var served = try io.concurrent(LengthServer.serve, .{ io, &server });
    defer served.cancel(io) catch {};
    var url_buf: [64]u8 = undefined;
    const url = try std.fmt.bufPrint(&url_buf, "ws://127.0.0.1:{d}/daemon", .{server.socket.address.getPort()});
    var bundle: std.crypto.Certificate.Bundle = .empty;
    defer bundle.deinit(gpa);
    const c = try Connection.open(gpa, io, url, &bundle);
    defer c.close();
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    for (LengthServer.lengths) |n|
        try std.testing.expectEqual(n, (try c.read(arena.allocator())).?.text.len);
}
