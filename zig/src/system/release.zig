// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The releases of gasho-daemon as gasho.4rtofl.org/daemon/ gives them (release.rs; #23, #24), for the update (#26):
//!
//!   <base>/latest.json                       the latest release's manifest.json (404 while there are pre-releases only)
//!   <base>/<version>/manifest.json           { version, platforms: { <machine>: { file, sha256, size } } }
//!   <base>/<version>/<file>                  the tarball of a machine: a redirect to GitHub, which redirects again
//!
//! <base> is GASHO_DAEMON_RELEASES (install.zig). A tarball is downloaded beside the versions, checked against its size
//! and SHA-256 in the manifest, and unpacked; nothing is put in place before all of it is checked.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const Why = @import("../base/why.zig").Why;
const osError = @import("../base/why.zig").osError;
const json = @import("../base/json.zig");
const http = @import("../base/http.zig");
const install = @import("install.zig");
const embed = @import("embed");

/// How long reading a manifest may take.
const json_timeout: Io.Duration = .fromSeconds(60);
/// How long downloading a tarball may take, redirects included.
pub const download_timeout: Io.Duration = .fromSeconds(10 * 60);
/// A manifest is a few hundred bytes; past this it is no manifest.
const json_limit = 1024 * 1024;
/// A tarball is a few MB; a manifest that says more is not believed.
const tarball_limit: u64 = 1024 * 1024 * 1024;

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// The tarball of a machine, as the manifest gives it.
pub const Asset = struct {
    file: []const u8,
    sha256: []const u8,
    size: u64,
};

/// A release's manifest.json.
pub const Manifest = struct {
    version: []const u8,
    platforms: std.array_hash_map.String(Asset),
};

const user_agent = "gasho-daemon/" ++ embed.daemon_version;

const Got = union(enum) { response: http.Response, err: anyerror };

fn get(arena: Allocator, io: Io, request: http.Request) error{ OutOfMemory, Canceled }!Got {
    var r = request;
    var ca = http.bundleFromPem(arena, io, embed.cacert_pem) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => return .{ .err = e },
    };
    r.ca = &ca;
    r.user_agent = user_agent;
    const response = http.send(arena, io, r) catch |e| switch (@as(anyerror, e)) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return .{ .err = e },
    };
    return .{ .response = response };
}

/// What GET `url` gave: the body, or null for 404.
fn getText(arena: Allocator, io: Io, url: []const u8, why: *Why) Error!?[]const u8 {
    const res = switch (try get(arena, io, .{ .url = url, .timeout = json_timeout, .max_body = json_limit })) {
        .err => |e| return why.fail(arena, "{s} を読めませんでした：{s}", .{ url, try http.errorTextFor(arena, e, url) }),
        .response => |r| r,
    };
    if (res.status == 404) return null;
    if (res.status != 200) return why.fail(arena, "{s} を読めませんでした：HTTP {d}", .{ url, res.status });
    return res.body;
}

/// Reads a manifest.json. `version`, when given, is the version it must say.
pub fn parseManifest(arena: Allocator, text: []const u8, version: ?[]const u8, why: *Why) error{ Failed, OutOfMemory }!Manifest {
    var diag: json.Diagnostic = .{};
    const v = json.parseWith(arena, text, &diag) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return why.fail(arena, "manifest.json が JSON ではありません：{f}", .{diag}),
    };
    const said = json.Value.asString(v.get("version")) orelse "";
    if (!install.isVersion(said)) return why.fail(arena, "manifest.json に版がありません。", .{});
    if (version) |wanted| if (!std.mem.eql(u8, said, wanted))
        return why.fail(arena, "manifest.json の版が {s} ではなく {s} でした。", .{ wanted, said });
    var platforms: std.array_hash_map.String(Asset) = .empty;
    if (json.Value.asObject(v.get("platforms"))) |object| {
        for (object.keys(), object.values()) |name, p| {
            const file = json.Value.asString(p.get("file")) orelse "";
            const sha256 = json.Value.asString(p.get("sha256")) orelse "";
            const size = json.Value.asU64(p.get("size"));
            // The file is a name in the release's folder: part of a URL and of a path.
            var plain = file.len > 0 and file[0] != '.';
            for (file) |b| if (!(std.ascii.isAlphanumeric(b) or b == '.' or b == '-' or b == '_')) {
                plain = false;
            };
            var hex = sha256.len == 64;
            for (sha256) |b| if (!(std.ascii.isDigit(b) or (b >= 'a' and b <= 'f'))) {
                hex = false;
            };
            const n = size orelse 0;
            if (!(plain and hex and n > 0 and n <= tarball_limit))
                return why.fail(arena, "manifest.json の {s} の書き方が正しくありません。", .{name});
            try platforms.put(arena, name, .{ .file = file, .sha256 = sha256, .size = n });
        }
    }
    return .{ .version = said, .platforms = platforms };
}

/// Where the latest release is told: <base>/latest.json.
pub fn latestUrl(arena: Allocator, base: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s}/latest.json", .{base});
}

fn parseAt(arena: Allocator, url: []const u8, text: []const u8, version: ?[]const u8, why: *Why) error{ Failed, OutOfMemory }!Manifest {
    return parseManifest(arena, text, version, why) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Failed => return why.fail(arena, "{s}: {s}", .{ url, why.text }),
    };
}

/// The latest release's version (latestUrl), or null while there is none (while there are pre-releases only).
pub fn latestVersion(arena: Allocator, io: Io, base: []const u8, why: *Why) Error!?[]const u8 {
    const url = try latestUrl(arena, base);
    const text = try getText(arena, io, url, why) orelse return null;
    return (try parseAt(arena, url, text, null, why)).version;
}

/// The manifest of `version` (<base>/<version>/manifest.json).
pub fn manifest(arena: Allocator, io: Io, base: []const u8, version: []const u8, why: *Why) Error!Manifest {
    const url = try std.fmt.allocPrint(arena, "{s}/{s}/manifest.json", .{ base, version });
    const text = try getText(arena, io, url, why) orelse
        return why.fail(arena, "gasho-daemon {s} のリリースがありません（{s} が 404）。", .{ version, url });
    return parseAt(arena, url, text, version, why);
}

/// The URL of a release's tarball.
pub fn assetUrl(arena: Allocator, base: []const u8, version: []const u8, asset: Asset) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s}/{s}/{s}", .{ base, version, asset.file });
}

/// Hears how many bytes have come each time some have.
pub const Told = struct {
    ctx: *anyopaque,
    call: *const fn (ctx: *anyopaque, got: u64) void,
};

/// The body of a download: written into `to` (made at the first byte), counted and hashed.
const Download = struct {
    io: Io,
    to: []const u8,
    size: u64,
    told: ?Told,
    file: ?Io.File = null,
    got: u64 = 0,
    hash: std.crypto.hash.sha2.Sha256 = .init(.{}),
    too_long: bool = false,
    file_error: ?anyerror = null,
    writer: Io.Writer,

    fn drain(w: *Io.Writer, data: []const []const u8, splat: usize) Io.Writer.Error!usize {
        const d: *Download = @alignCast(@fieldParentPtr("writer", w));
        var n: usize = 0;
        for (data, 0..) |bytes, i| {
            const times: usize = if (i == data.len - 1) splat else 1;
            for (0..times) |_| {
                try d.take(bytes);
                n += bytes.len;
            }
        }
        return n;
    }

    fn take(d: *Download, bytes: []const u8) Io.Writer.Error!void {
        if (bytes.len == 0) return;
        const file = d.file orelse opened: {
            const f = Dir.cwd().createFile(d.io, d.to, .{ .exclusive = true }) catch |e| {
                d.file_error = e;
                return error.WriteFailed;
            };
            d.file = f;
            break :opened f;
        };
        d.got += bytes.len;
        if (d.got > d.size) {
            d.too_long = true;
            return error.WriteFailed;
        }
        d.hash.update(bytes);
        file.writeStreamingAll(d.io, bytes) catch |e| {
            d.file_error = e;
            return error.WriteFailed;
        };
        if (d.told) |t| t.call(t.ctx, d.got);
    }
};

/// Downloads `url` into `to` (a new file), following redirects, and checks it against `asset`'s size and SHA-256. A
/// download that is cut off, longer or shorter, or whose SHA-256 differs fails; the caller removes `to`.
pub fn download(arena: Allocator, io: Io, url: []const u8, asset: Asset, to: []const u8, why: *Why) Error!void {
    return downloadTelling(arena, io, url, asset, to, null, why);
}

/// `download`, with `told` hearing how many bytes have come each time some have.
pub fn downloadTelling(arena: Allocator, io: Io, url: []const u8, asset: Asset, to: []const u8, told: ?Told, why: *Why) Error!void {
    var sink: Download = .{
        .io = io,
        .to = to,
        .size = asset.size,
        .told = told,
        .writer = .{ .vtable = &.{ .drain = Download.drain }, .buffer = &.{} },
    };
    defer if (sink.file) |f| f.close(io);
    const got = try get(arena, io, .{
        .url = url,
        .timeout = download_timeout,
        // The bytes as the release has them: the SHA-256 is theirs.
        .headers = &.{.{ .name = "accept-encoding", .value = "identity" }},
        .max_body = std.math.maxInt(usize),
        .sink = &sink.writer,
    });
    if (sink.too_long)
        return why.fail(arena, "{s} が manifest.json の大きさ（{d} バイト）より大きいので、やめました。", .{ url, asset.size });
    if (sink.file_error) |e| return why.fail(arena, "{s}: {s}", .{ to, try osError(arena, e) });
    const res = switch (got) {
        .err => |e| {
            if (sink.got > 0) return why.fail(arena, "{s} を取れませんでした：途中で切れました（{d} バイト）：{s}", .{ url, sink.got, try http.errorTextFor(arena, e, url) });
            return why.fail(arena, "{s} を取れませんでした：{s}", .{ url, try http.errorTextFor(arena, e, url) });
        },
        .response => |r| r,
    };
    if (res.status == 404) return why.fail(arena, "{s} がありません（404）。", .{url});
    if (res.status != 200) return why.fail(arena, "{s} を取れませんでした：HTTP {d}", .{ url, res.status });
    if (sink.file == null) {
        // An empty body: the file is made all the same.
        sink.file = Dir.cwd().createFile(io, to, .{ .exclusive = true }) catch |e|
            return why.fail(arena, "{s}: {s}", .{ to, try osError(arena, e) });
    }
    if (sink.got != asset.size)
        return why.fail(arena, "{s} の大きさが {d} バイトで、manifest.json の {d} バイトと合いません。", .{ url, sink.got, asset.size });
    var digest: [32]u8 = undefined;
    sink.hash.final(&digest);
    const hex = try std.fmt.allocPrint(arena, "{x}", .{&digest});
    if (!std.mem.eql(u8, hex, asset.sha256))
        return why.fail(arena, "{s} の SHA-256 が manifest.json と合いません（{s}、manifest.json は {s}）。", .{ url, hex, asset.sha256 });
}

/// Unpacks a release's tarball (gzipped) into `into`, an empty folder. An entry that would land outside it is left out
/// (one with "..") or refused (through a link), and nothing that is there is written over, as the tar crate does.
pub fn unpack(arena: Allocator, io: Io, tarball: []const u8, into: []const u8, why: *Why) Error!void {
    const file = Dir.cwd().openFile(io, tarball, .{}) catch |e|
        return why.fail(arena, "{s}: {s}", .{ tarball, try osError(arena, e) });
    defer file.close(io);
    var file_buffer: [16 * 1024]u8 = undefined;
    var reader = file.reader(io, &file_buffer);
    const window = try arena.alloc(u8, std.compress.flate.max_window_len);
    var gzip: std.compress.flate.Decompress = .init(&reader.interface, .gzip, window);
    unpackInto(arena, io, &gzip.reader, into) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => {
            const cause: anyerror = if (e != error.ReadFailed) e else if (gzip.err) |x| x else if (reader.err) |x| x else e;
            return why.fail(arena, "{s} を展開できませんでした：{s}", .{ tarball, try osError(arena, cause) });
        },
    };
}

/// An entry's path below the folder it is unpacked into (without "." and a leading "/"); null when it has "..".
fn entryPath(arena: Allocator, name: []const u8) Allocator.Error!?[]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var parts = std.mem.tokenizeScalar(u8, name, '/');
    while (parts.next()) |p| {
        if (std.mem.eql(u8, p, ".")) continue;
        if (std.mem.eql(u8, p, "..")) return null;
        if (out.items.len > 0) try out.append(arena, '/');
        try out.appendSlice(arena, p);
    }
    return out.items;
}

fn unpackInto(arena: Allocator, io: Io, tar: *Io.Reader, into: []const u8) !void {
    var name_buffer: [Dir.max_path_bytes]u8 = undefined;
    var link_buffer: [Dir.max_path_bytes]u8 = undefined;
    var it: std.tar.Iterator = .init(tar, .{ .file_name_buffer = &name_buffer, .link_name_buffer = &link_buffer });
    const root = try Dir.cwd().realPathFileAlloc(io, into, arena);
    var dir = try Dir.cwd().openDir(io, into, .{});
    defer dir.close(io);
    var contents_buffer: [16 * 1024]u8 = undefined;
    while (try it.next()) |entry| {
        const path = try entryPath(arena, entry.name) orelse continue;
        if (path.len == 0) continue;
        if (std.fs.path.dirname(path)) |parent| {
            try dir.createDirPath(io, parent);
            // Not through a link to a folder outside.
            const real = try dir.realPathFileAlloc(io, parent, arena);
            if (!std.mem.eql(u8, real, root) and install.below(real, root) == null) return error.EntryOutsideTheFolder;
        }
        const permissions: Io.File.Permissions = .fromMode(@intCast(entry.mode & 0o777));
        switch (entry.kind) {
            .directory => try dir.createDirPath(io, path),
            .file => {
                const out = try dir.createFile(io, path, .{ .exclusive = true, .permissions = permissions });
                defer out.close(io);
                var writer = out.writer(io, &contents_buffer);
                try it.streamRemaining(entry, &writer.interface);
                try writer.interface.flush();
                // Whatever the umask is, as the release has it.
                try out.setPermissions(io, permissions);
            },
            .sym_link => try dir.symLink(io, entry.link_name, path, .{}),
        }
    }
    // What follows the last entry is read too: gzip's checksum is at its end.
    _ = try tar.discardRemaining();
}

// ---- tests (release/tests.rs) ---------------------------------------------------------------------------------------

const testing = std.testing;
const fake = @import("release_fake.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");

fn expectContains(text: []const u8, part: []const u8) !void {
    if (std.mem.indexOf(u8, text, part) != null) return;
    std.debug.print("\"{s}\" is not in \"{s}\"\n", .{ part, text });
    return error.TestExpectedContains;
}

test "the latest version is none while there are pre releases only" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: fake.Server = undefined;
    try s.start(io, a);
    defer s.stop(io);
    var why: Why = .{};
    try testing.expectEqual(null, try latestVersion(a, io, s.base, &why));
    const m = try s.release(try fake.release(a, "1.2.3", .{}));
    try s.answer("/latest.json", .{ .body = try fake.manifestJson(a, m) });
    try testing.expectEqualStrings("1.2.3", (try latestVersion(a, io, s.base, &why)).?);
    try s.answer("/latest.json", .{ .status = 500 });
    try testing.expectError(error.Failed, latestVersion(a, io, s.base, &why));
    try expectContains(why.text, "latest.json を読めませんでした：HTTP 500");
    try s.answer("/latest.json", .{ .body = "{\"version\":\"latest\"}" });
    try testing.expectError(error.Failed, latestVersion(a, io, s.base, &why));
    try expectContains(why.text, "manifest.json に版がありません");
}

// 4rtofl/Gasho.Daemon#343: there is one version of gasho-daemon, always the latest; /stable/ is never read.
test "the latest version is always the one of latest json" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: fake.Server = undefined;
    try s.start(io, a);
    defer s.stop(io);
    var why: Why = .{};
    try testing.expectEqualStrings(try std.fmt.allocPrint(a, "{s}/latest.json", .{s.base}), try latestUrl(a, s.base));
    const newer = try s.release(try fake.release(a, "1.3.0", .{}));
    try s.answer("/latest.json", .{ .body = try fake.manifestJson(a, newer) });
    const older = try s.release(try fake.release(a, "1.2.3", .{}));
    try s.answer("/stable/latest.json", .{ .body = try fake.manifestJson(a, older) });
    try testing.expectEqualStrings("1.3.0", (try latestVersion(a, io, s.base, &why)).?);
    for (s.askedPaths()) |p| try testing.expect(std.mem.indexOf(u8, p, "/stable/") == null);
}

test "a manifest is read with the tarball of each machine and one that is not believed is refused" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: fake.Server = undefined;
    try s.start(io, a);
    defer s.stop(io);
    var why: Why = .{};
    const m = try s.release(try fake.release(a, "1.2.3", .{}));
    const read = try manifest(a, io, s.base, "1.2.3", &why);
    try testing.expectEqualStrings(try fake.manifestJson(a, m), try fake.manifestJson(a, read));
    try testing.expectError(error.Failed, manifest(a, io, s.base, "1.2.4", &why));
    try testing.expectEqualStrings(
        try std.fmt.allocPrint(a, "gasho-daemon 1.2.4 のリリースがありません（{s}/1.2.4/manifest.json が 404）。", .{s.base}),
        why.text,
    );
    // Another version's manifest at this version's place.
    try s.answer("/1.2.4/manifest.json", .{ .body = try fake.manifestJson(a, m) });
    try testing.expectError(error.Failed, manifest(a, io, s.base, "1.2.4", &why));
    try expectContains(why.text, "版が 1.2.4 ではなく 1.2.3 でした");

    const sha: [64]u8 = @splat('a');
    const upper: [64]u8 = @splat('A');
    for ([_][]const u8{
        "{\"file\":\"../../x.tar.gz\",\"sha256\":\"" ++ sha ++ "\",\"size\":1}",
        "{\"file\":\".hidden\",\"sha256\":\"" ++ sha ++ "\",\"size\":1}",
        "{\"file\":\"a/b.tar.gz\",\"sha256\":\"" ++ sha ++ "\",\"size\":1}",
        "{\"file\":\"x.tar.gz\",\"sha256\":\"" ++ upper ++ "\",\"size\":1}",
        "{\"file\":\"x.tar.gz\",\"sha256\":\"" ++ sha ++ "\",\"size\":0}",
        "{\"file\":\"x.tar.gz\",\"sha256\":\"" ++ sha ++ "\",\"size\":-1}",
        "{\"file\":\"x.tar.gz\",\"sha256\":\"" ++ sha ++ "\"}",
    }) |p| {
        const bad = try std.fmt.allocPrint(a, "{{\"version\":\"1.2.3\",\"platforms\":{{\"linux-x64\":{s}}}}}", .{p});
        try testing.expectError(error.Failed, parseManifest(a, bad, "1.2.3", &why));
        try testing.expectEqualStrings("manifest.json の linux-x64 の書き方が正しくありません。", why.text);
    }
    try testing.expectError(error.Failed, parseManifest(a, "<html>", null, &why));
    try expectContains(why.text, "JSON ではありません");
}

test "a tarball is downloaded through the redirects and checked against its size and sha 256" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s: fake.Server = undefined;
    try s.start(io, a);
    defer s.stop(io);
    var why: Why = .{};
    const r = try fake.release(a, "1.2.3", .{});
    const m = try s.release(r);
    const asset = m.platforms.get(install.machine()).?;
    const url = try assetUrl(a, s.base, "1.2.3", asset);
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-release-");
    defer dir.deinit();

    const to = try dir.join(a, "a.tar.gz");
    try download(a, io, url, asset, to, &why);
    try testing.expectEqualSlices(u8, r.tarball, try fs.readFile(a, io, to));
    const asked = s.askedPaths();
    try testing.expectEqual(3, asked.len);
    try testing.expect(std.mem.startsWith(u8, asked[0], "/daemon/1.2.3/") and std.mem.startsWith(u8, asked[1], "/daemon/github/"));
    try testing.expect(std.mem.startsWith(u8, asked[2], "/daemon/assets/"));

    // Unpacked flat, with the mode of each file.
    const into = try dir.join(a, "release");
    try Dir.cwd().createDirPath(io, into);
    try unpack(a, io, to, into, &why);
    try testing.expect(@import("installer.zig").wholeRelease(a, io, into));
    var failure: util.RunError = .{};
    try testing.expectEqualStrings("1.2.3\n", try util.run(a, io, try install.binaryIn(a, into), &.{}, .{}, &failure));

    // Each way it can go wrong leaves the download for the caller to remove, and says why.
    const fails = struct {
        fn call(fa: Allocator, fio: Io, fs_: *fake.Server, d: *fs.TempDir, u: []const u8, name: []const u8, answer: fake.Answer, of: Asset) ![]const u8 {
            try fs_.tarball("1.2.3", answer);
            var w: Why = .{};
            try testing.expectError(error.Failed, download(fa, fio, u, of, try d.join(fa, name), &w));
            return w.text;
        }
    }.call;
    try expectContains(try fails(a, io, &s, &dir, url, "cut", .{ .cut = .{ .body = r.tarball, .send = 100 } }, asset), "途中で切れました（100 バイト）");
    try testing.expectEqualStrings(
        try std.fmt.allocPrint(a, "{s} がありません（404）。", .{url}),
        try fails(a, io, &s, &dir, url, "missing", .{ .status = 404 }, asset),
    );
    const other = try a.dupe(u8, r.tarball);
    other[20] ^= 1;
    const e = try fails(a, io, &s, &dir, url, "other", .{ .body = other }, asset);
    try expectContains(e, "の SHA-256 が manifest.json と合いません");
    try expectContains(e, try fake.sha256(a, r.tarball));
    const longer = try std.mem.concat(a, u8, &.{ r.tarball, "more" });
    const l = try fails(a, io, &s, &dir, url, "longer", .{ .body = longer }, asset);
    try expectContains(l, "manifest.json の大きさ");
    try expectContains(l, "より大きいので");
    try expectContains(try fails(a, io, &s, &dir, url, "shorter", .{ .body = r.tarball[0 .. r.tarball.len - 1] }, asset), "と合いません");
    // The file it would download into is there already: nothing is written over.
    try s.tarball("1.2.3", .{ .body = r.tarball });
    const there = try dir.join(a, "there");
    try fs.write(io, there, "x", .{});
    try testing.expectError(error.Failed, download(a, io, url, asset, there, &why));
    try testing.expectEqualStrings("x", try fs.readFile(a, io, there));
}

test "a tarball with an entry outside its folder is not unpacked there" {
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-release-");
    defer dir.deinit();
    const r = try fake.release(a, "1.2.3", .{ .extra = "../outside" });
    const tarball = try dir.join(a, "a.tar.gz");
    try fs.write(io, tarball, r.tarball, .{});
    const into = try dir.join(a, "in");
    try Dir.cwd().createDirPath(io, into);
    // Left out: nothing lands outside.
    try unpack(a, io, tarball, into, &why);
    try testing.expect(!fs.exists(io, try dir.join(a, "outside")));

    const not = try dir.join(a, "not");
    try fs.write(io, not, "not gzip", .{});
    const into2 = try dir.join(a, "in2");
    try Dir.cwd().createDirPath(io, into2);
    try testing.expectError(error.Failed, unpack(a, io, not, into2, &why));
    try expectContains(why.text, "を展開できませんでした");
}

// The real releases (gasho.4rtofl.org/daemon/, through its redirects to GitHub), on the network: run by hand with
// GASHO_DAEMON_CHECK_VERSION set (release/tests.rs has it as #[ignore]).
test "the real releases are downloaded through their redirects" {
    const version = util.getenv("GASHO_DAEMON_CHECK_VERSION") orelse return error.SkipZigTest;
    const io = testing.io;
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    const base = install.releasesBase();
    const m = try manifest(a, io, base, version, &why);
    try testing.expect(m.platforms.count() > 0);
    var dir = try fs.TempDir.init(io, testing.allocator, "gs-release-");
    defer dir.deinit();
    for (m.platforms.keys(), m.platforms.values()) |platform, asset| {
        const to = try dir.join(a, asset.file);
        try download(a, io, try assetUrl(a, base, version, asset), asset, to, &why);
        const into = try dir.join(a, platform);
        try Dir.cwd().createDirPath(io, into);
        try unpack(a, io, to, into, &why);
        try testing.expect(@import("installer.zig").wholeRelease(a, io, into));
    }
    _ = try latestVersion(a, io, base, &why);
}
