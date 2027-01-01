// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A stand-in for gasho.4rtofl.org/daemon/ in the tests (release/fake.rs): an HTTP server on 127.0.0.1 that answers
//! each path as told, and releases made up for it, whose gasho-daemon is a shell script that prints its version. A
//! tarball is reached as the real one is: through two redirects.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const install = @import("install.zig");
const release_zig = @import("release.zig");
const Manifest = release_zig.Manifest;
const Asset = release_zig.Asset;

/// How the server answers a path.
pub const Answer = union(enum) {
    body: []const u8,
    /// 302 to another path of the server.
    redirect: []const u8,
    status: u16,
    /// Says the whole length but sends the first `send` bytes and closes.
    cut: struct { body: []const u8, send: usize },
};

pub const Server = struct {
    io: Io,
    arena: Allocator,
    base: []const u8,
    listener: Io.net.Server,
    group: Io.Group = .init,
    mutex: Io.Mutex = .init,
    answers: std.array_hash_map.String(Answer) = .empty,
    asked: std.ArrayList([]const u8) = .empty,

    /// What it is told and asked lives in `arena` (used by one task at a time: under `mutex`).
    pub fn start(s: *Server, io: Io, arena: Allocator) !void {
        var address = try Io.net.IpAddress.parse("127.0.0.1", 0);
        s.* = .{ .io = io, .arena = arena, .base = "", .listener = try address.listen(io, .{}) };
        s.base = try std.fmt.allocPrint(arena, "http://127.0.0.1:{d}/daemon", .{s.listener.socket.address.getPort()});
        try s.group.concurrent(io, accept, .{s});
    }

    pub fn stop(s: *Server, io: Io) void {
        s.group.cancel(io);
        s.listener.deinit(io);
    }

    /// Answers `path` (under /daemon) so.
    pub fn answer(s: *Server, path: []const u8, a: Answer) !void {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        try s.answers.put(s.arena, try std.fmt.allocPrint(s.arena, "/daemon{s}", .{path}), a);
    }

    /// The paths asked for, in order.
    pub fn askedPaths(s: *Server) []const []const u8 {
        s.mutex.lockUncancelable(s.io);
        defer s.mutex.unlock(s.io);
        return s.asked.items;
    }

    /// Serves `r` as the real releases are: its manifest, and its tarball for this machine through two redirects.
    /// Returns the manifest.
    pub fn release(s: *Server, r: Release) !Manifest {
        const a = s.scratch();
        const v = r.version;
        const machine = install.machine();
        const file = try std.fmt.allocPrint(a, "gasho-daemon-{s}.tar.gz", .{machine});
        var m: Manifest = .{ .version = v, .platforms = .empty };
        try m.platforms.put(a, machine, .{ .file = file, .sha256 = try sha256(a, r.tarball), .size = r.tarball.len });
        try s.answer(try std.fmt.allocPrint(a, "/{s}/manifest.json", .{v}), .{ .body = try manifestJson(a, m) });
        try s.answer(try std.fmt.allocPrint(a, "/{s}/{s}", .{ v, file }), .{ .redirect = try std.fmt.allocPrint(a, "/github/{s}/{s}", .{ v, file }) });
        try s.answer(try std.fmt.allocPrint(a, "/github/{s}/{s}", .{ v, file }), .{ .redirect = try std.fmt.allocPrint(a, "/assets/{s}/{s}", .{ v, file }) });
        try s.answer(try std.fmt.allocPrint(a, "/assets/{s}/{s}", .{ v, file }), .{ .body = r.tarball });
        return m;
    }

    /// The arena, for what the test's own task makes between requests.
    fn scratch(s: *Server) Allocator {
        return s.arena;
    }

    /// Answers the tarball of `version` (at the end of the redirects) so instead.
    pub fn tarball(s: *Server, version: []const u8, a: Answer) !void {
        try s.answer(try std.fmt.allocPrint(s.arena, "/assets/{s}/gasho-daemon-{s}.tar.gz", .{ version, install.machine() }), a);
    }

    fn accept(s: *Server) Io.Cancelable!void {
        while (true) {
            const stream = s.listener.accept(s.io) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => return,
            };
            s.group.concurrent(s.io, serve, .{ s, stream }) catch stream.close(s.io);
        }
    }

    fn serve(s: *Server, stream: Io.net.Stream) Io.Cancelable!void {
        defer stream.close(s.io);
        s.handle(stream) catch |e| if (e == error.Canceled) return error.Canceled;
    }

    fn handle(s: *Server, stream: Io.net.Stream) !void {
        var in_buffer: [8192]u8 = undefined;
        var out_buffer: [1024]u8 = undefined;
        var in = stream.reader(s.io, &in_buffer);
        var out = stream.writer(s.io, &out_buffer);
        const first = try in.interface.takeDelimiterInclusive('\n');
        var words = std.mem.splitScalar(u8, first, ' ');
        _ = words.next();
        const target = words.next() orelse "";
        var found: ?Answer = null;
        {
            s.mutex.lockUncancelable(s.io);
            defer s.mutex.unlock(s.io);
            const path = try s.arena.dupe(u8, target);
            try s.asked.append(s.arena, path);
            found = s.answers.get(path);
        }
        while (true) {
            const line = try in.interface.takeDelimiterInclusive('\n');
            if (std.mem.eql(u8, line, "\r\n")) break;
        }
        const w = &out.interface;
        switch (found orelse Answer{ .status = 404 }) {
            .body => |b| {
                try w.print("HTTP/1.1 200 OK\r\nContent-Length: {d}\r\nConnection: close\r\n\r\n", .{b.len});
                try w.writeAll(b);
            },
            .redirect => |to| try w.print("HTTP/1.1 302 Found\r\nLocation: /daemon{s}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", .{to}),
            .status => |code| try w.print("HTTP/1.1 {d} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", .{code}),
            .cut => |c| {
                try w.print("HTTP/1.1 200 OK\r\nContent-Length: {d}\r\nConnection: close\r\n\r\n", .{c.body.len});
                try w.writeAll(c.body[0..c.send]);
            },
        }
        try w.flush();
    }
};

pub fn sha256(arena: Allocator, bytes: []const u8) Allocator.Error![]const u8 {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    return std.fmt.allocPrint(arena, "{x}", .{&digest});
}

pub fn manifestJson(arena: Allocator, m: Manifest) Allocator.Error![]const u8 {
    var platforms: json.Value = json.empty_object;
    for (m.platforms.keys(), m.platforms.values()) |name, asset| {
        try json.put(arena, &platforms, name, try json.from(arena, .{ .file = asset.file, .sha256 = asset.sha256, .size = asset.size }));
    }
    var v: json.Value = json.empty_object;
    try json.put(arena, &v, "version", .{ .string = m.version });
    try json.put(arena, &v, "platforms", platforms);
    return js.stringifyPretty(arena, v);
}

/// A release made up for the tests.
pub const Release = struct {
    version: []const u8,
    tarball: []const u8,
};

/// What goes into a made-up release's tarball.
pub const Contents = struct {
    /// gasho-daemon says this version instead of the release's.
    prints: ?[]const u8 = null,
    /// Without gasho-terminal-host (not a whole release).
    no_terminal_host: bool = false,
    /// An entry with this path, besides.
    extra: ?[]const u8 = null,
};

fn add(tar: *Io.Writer, path: []const u8, mode: u32, body: []const u8) !void {
    var h = std.tar.Writer.Header.init(.regular);
    // Written into the header as it is, also a name with "..".
    @memset(&h.name, 0);
    @memcpy(h.name[0..path.len], path);
    try h.setSize(body.len);
    try h.setMode(mode);
    try h.write(tar);
    try tar.writeAll(body);
    try tar.splatByteAll(0, (512 - body.len % 512) % 512);
}

/// A release of `version` whose gasho-daemon prints its version, beside gasho-terminal-host and claude-plugin/.
pub fn release(arena: Allocator, version: []const u8, c: Contents) !Release {
    var tar: Io.Writer.Allocating = .init(arena);
    const prints = c.prints orelse version;
    try add(&tar.writer, "gasho-daemon", 0o755, try std.fmt.allocPrint(arena, "#!/bin/sh\necho {s}\n", .{prints}));
    if (!c.no_terminal_host) try add(&tar.writer, "gasho-terminal-host", 0o755, "#!/bin/sh\n");
    try add(&tar.writer, "claude-plugin/.claude-plugin/plugin.json", 0o644, "{\"name\":\"gasho\"}\n");
    if (c.extra) |extra| try add(&tar.writer, extra, 0o644, "x\n");
    try tar.writer.splatByteAll(0, 1024);

    var out: Io.Writer.Allocating = .init(arena);
    try out.ensureTotalCapacity(64);
    var gzip = try std.compress.flate.Compress.Raw.init(&out.writer, try arena.alloc(u8, std.compress.flate.max_window_len), .gzip);
    try gzip.writer.writeAll(tar.written());
    try gzip.finish();
    return .{ .version = version, .tarball = out.written() };
}
