// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The Chromium that draws the pages (browser/chromium.rs): one the working server has (Chrome, Chromium or Edge), else
//! one that gasho-daemon downloaded, which it does only when the person asks for it. The downloaded one is
//! chrome-headless-shell of Chrome for Testing, of one version named here with its size and SHA-256: nothing is unpacked
//! before both match, and it is put in place whole, by a rename.

const std = @import("std");
const builtin = @import("builtin");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const fs = @import("../../base/fs.zig");
const util = @import("../../base/util.zig");
const http = @import("../../base/http.zig");
const why_zig = @import("../../base/why.zig");
const Why = why_zig.Why;
const unique = @import("unique.zig").unique;

const Sha256 = std.crypto.hash.sha2.Sha256;

/// Names the program to use, before every other.
pub const bin_env = "GASHO_BROWSER_BIN";

/// The version of Chrome for Testing that is downloaded.
const version_downloaded = "159.0.8154.112";
const downloads = "https://storage.googleapis.com/chrome-for-testing-public";
const program = "chrome-headless-shell";
const download_timeout: Io.Duration = .fromSeconds(10 * 60);

pub const Asset = struct { file: []const u8, sha256: []const u8, size: u64 };

/// What to download, and where it is put.
pub const Download = struct {
    url: []const u8,
    asset: Asset,
    /// The folder's name: the version.
    version: []const u8,
};

/// The download for this machine; null where Chrome for Testing has none that gasho-daemon knows.
pub fn forThisMachine() ?Download {
    const os = builtin.os.tag;
    const arch = builtin.cpu.arch;
    if (os == .linux and arch == .x86_64) return made("linux64", "698e182d4e1144476a76e1453057a7cd8b4a5532270ff8813942df620b02a802", 131_970_436);
    if (os == .macos and arch == .aarch64) return made("mac-arm64", "8f64b835cbc04ab0a6f6cf014fcf5b1acd97bc386045e96d5e3d8fddc9714a54", 105_866_992);
    return null;
}

fn made(comptime platform: []const u8, sha256: []const u8, size: u64) Download {
    const file = program ++ "-" ++ platform ++ ".zip";
    return .{
        .url = downloads ++ "/" ++ version_downloaded ++ "/" ++ platform ++ "/" ++ file,
        .asset = .{ .file = file, .sha256 = sha256, .size = size },
        .version = version_downloaded,
    };
}

pub fn isProgram(io: Io, p: []const u8) bool {
    const st = Io.Dir.cwd().statFile(io, p, .{}) catch return false;
    return st.kind == .file and st.permissions.toMode() & 0o111 != 0;
}

/// Chrome, Chromium or Edge as this machine has it. `path` is PATH. The programs themselves come before their wrappers
/// in PATH, which add processes of their own that hold the pipes. One from a snap is left out: it may not read the
/// state folder nor take the pipes.
pub fn installed(a: Allocator, io: Io, path: []const u8, home: []const u8) Allocator.Error!?[]const u8 {
    const mac = builtin.os.tag == .macos;
    const fixed: []const []const u8 = if (mac) &.{
        "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "Applications/Chromium.app/Contents/MacOS/Chromium",
        "Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    } else &.{
        "opt/google/chrome/chrome",
        "usr/lib/chromium/chromium",
        "usr/lib64/chromium-browser/chromium-browser",
        "opt/microsoft/msedge/msedge",
    };
    var candidates: std.ArrayList([]const u8) = .empty;
    for (fixed) |p| try candidates.append(a, try std.fmt.allocPrint(a, "/{s}", .{p}));
    if (mac) for (fixed) |p| try candidates.append(a, try std.fmt.allocPrint(a, "{s}/{s}", .{ std.mem.trimEnd(u8, home, "/"), p }));
    for ([_][]const u8{ "google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "microsoft-edge-stable", "microsoft-edge" }) |name| {
        var dirs = std.mem.splitScalar(u8, path, ':');
        while (dirs.next()) |d| {
            if (!std.mem.startsWith(u8, d, "/")) continue;
            try candidates.append(a, try std.fmt.allocPrint(a, "{s}/{s}", .{ std.mem.trimEnd(u8, d, "/"), name }));
        }
    }
    for (candidates.items) |p| if (isProgram(io, p) and !try ofASnap(a, io, p)) return p;
    return null;
}

fn inSnap(p: []const u8) bool {
    var parts = std.mem.tokenizeScalar(u8, p, '/');
    while (parts.next()) |c| if (std.mem.eql(u8, c, "snap")) return true;
    return false;
}

fn ofASnap(a: Allocator, io: Io, p: []const u8) Allocator.Error!bool {
    if (inSnap(p)) return true;
    if (fs.canonicalize(a, io, p)) |real| {
        if (inSnap(real)) return true;
    } else |_| {}
    // Ubuntu's /usr/bin/chromium-browser is a script that runs the snap.
    const st = Io.Dir.cwd().statFile(io, p, .{}) catch return false;
    if (st.size >= 64 * 1024) return false;
    const text = fs.readText(a, io, p) catch return false;
    return std.mem.find(u8, text, "/snap/bin/") != null;
}

/// The program to draw with. `dir` is where the downloaded one is put. In `a`.
pub fn find(a: Allocator, io: Io, dir: []const u8) Allocator.Error!?[]const u8 {
    if (util.getenv(bin_env)) |named| if (named.len > 0) return try a.dupe(u8, named);
    if (try installed(a, io, util.getenv("PATH") orelse "", util.homeDir())) |p| return p;
    return downloaded(a, io, dir, forThisMachine() orelse return null);
}

/// Whether this machine keeps a program that no package put there from the namespaces that Chromium's sandbox is made
/// of: Ubuntu does from 23.10 on, unless an AppArmor profile names the program, as a package's does. A downloaded one
/// would not start, so it is not downloaded. `proc_dir` is /proc.
pub fn barsSandbox(io: Io, proc_dir: []const u8) bool {
    const is = struct {
        fn f(i: Io, dir: []const u8, name: []const u8, value: []const u8) bool {
            var path: [Io.Dir.max_path_bytes]u8 = undefined;
            const full = std.fmt.bufPrint(&path, "{s}/sys/{s}", .{ dir, name }) catch return false;
            var buffer: [64]u8 = undefined;
            const text = Io.Dir.cwd().readFile(i, full, &buffer) catch return false;
            return std.mem.eql(u8, std.mem.trim(u8, text, " \t\r\n"), value);
        }
    }.f;
    return is(io, proc_dir, "kernel/apparmor_restrict_unprivileged_userns", "1") or
        is(io, proc_dir, "kernel/unprivileged_userns_clone", "0") or
        is(io, proc_dir, "user/max_user_namespaces", "0");
}

/// The downloaded program of `d`, once it is in place.
pub fn downloaded(a: Allocator, io: Io, dir: []const u8, d: Download) Allocator.Error!?[]const u8 {
    const p = try std.fmt.allocPrint(a, "{s}/{s}/" ++ program, .{ dir, d.version });
    return if (isProgram(io, p)) p else null;
}

/// How the bytes of a download are asked for; `user_agent` and `ca` are the daemon's.
pub const Web = struct {
    user_agent: []const u8 = "gasho-daemon",
    ca: ?*const std.crypto.Certificate.Bundle = null,
};

/// Hears how many bytes have come.
pub const Told = struct {
    ctx: *anyopaque,
    f: *const fn (ctx: *anyopaque, got: u64) void,
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

/// Downloads `d` into `dir`, and removes the versions before it. What does not match its size and SHA-256 is removed,
/// unpacked by nobody. In `a`.
pub fn fetch(a: Allocator, io: Io, dir: []const u8, d: Download, web: Web, told: Told, why: *Why) Error![]const u8 {
    if (try downloaded(a, io, dir, d)) |p| return p;
    const put = "Chromium を置けませんでした：{s}";
    Io.Dir.cwd().createDirPath(io, dir) catch |e| return why.fail(a, put, .{try why_zig.osError(a, e)});
    // A name of its own, removed with all it holds whatever happens.
    const tmp = try std.fmt.allocPrint(a, "{s}/.download-{s}", .{ dir, try unique(a) });
    Io.Dir.cwd().createDir(io, tmp, .default_dir) catch |e| return why.fail(a, put, .{try why_zig.osError(a, e)});
    defer removeTree(io, tmp);

    const zip = try std.fmt.allocPrint(a, "{s}/chromium.zip", .{tmp});
    try download(a, io, d, zip, web, told, why);
    const into = try std.fmt.allocPrint(a, "{s}/chromium", .{tmp});
    var zip_why: Why = .{};
    unzip(a, io, zip, into, &zip_why) catch |e| switch (e) {
        error.Failed => return why.fail(a, "Chromium を展開できませんでした：{s}", .{zip_why.text}),
        else => |x| return x,
    };
    if (!isProgram(io, try std.fmt.allocPrint(a, "{s}/" ++ program, .{into}))) {
        why.text = "取ってきた Chromium に " ++ program ++ " がありません。";
        return error.Failed;
    }
    const to = try std.fmt.allocPrint(a, "{s}/{s}", .{ dir, d.version });
    // What is there has no program that runs (downloaded, above).
    removeTree(io, to);
    fs.rename(io, into, to) catch |e| return why.fail(a, put, .{try why_zig.osError(a, e)});
    removeTree(io, tmp);
    removeOthers(a, io, dir, d.version) catch {};
    return std.fmt.allocPrint(a, "{s}/" ++ program, .{to});
}

fn removeTree(io: Io, path: []const u8) void {
    const old = io.swapCancelProtection(.blocked);
    defer _ = io.swapCancelProtection(old);
    Io.Dir.cwd().deleteTree(io, path) catch {};
}

fn removeOthers(a: Allocator, io: Io, dir: []const u8, keep: []const u8) !void {
    var d = try Io.Dir.cwd().openDir(io, dir, .{ .iterate = true });
    defer d.close(io);
    var it = d.iterate();
    var others: std.ArrayList([]const u8) = .empty;
    while (try it.next(io)) |e| {
        if (std.mem.eql(u8, e.name, keep) or e.kind != .directory) continue;
        try others.append(a, try std.fmt.allocPrint(a, "{s}/{s}", .{ dir, e.name }));
    }
    for (others.items) |p| removeTree(io, p);
}

/// The body of a download as it comes: hashed, counted, written.
const Into = struct {
    writer: Io.Writer,
    io: Io,
    file: Io.File,
    size: u64,
    got: u64 = 0,
    hash: Sha256 = .init(.{}),
    told: Told,
    too_large: bool = false,
    file_error: ?anyerror = null,

    fn take(s: *Into, bytes: []const u8) Io.Writer.Error!void {
        if (bytes.len == 0) return;
        s.got += bytes.len;
        if (s.got > s.size) {
            s.too_large = true;
            return error.WriteFailed;
        }
        s.hash.update(bytes);
        s.file.writeStreamingAll(s.io, bytes) catch |e| {
            s.file_error = e;
            return error.WriteFailed;
        };
        s.told.f(s.told.ctx, s.got);
    }

    fn drain(w: *Io.Writer, data: []const []const u8, splat: usize) Io.Writer.Error!usize {
        const s: *Into = @alignCast(@fieldParentPtr("writer", w));
        var n: usize = 0;
        for (data[0 .. data.len - 1]) |d| {
            try s.take(d);
            n += d.len;
        }
        const last = data[data.len - 1];
        for (0..splat) |_| {
            try s.take(last);
            n += last.len;
        }
        return n;
    }
};

/// release.rs `download_telling`, with the words of a file's own hashes instead of a manifest.json's.
fn download(a: Allocator, io: Io, d: Download, to: []const u8, web: Web, told: Told, why: *Why) Error!void {
    const url = d.url;
    const failed = "{s} を取れませんでした：{s}";
    const larger = "{s} が 決めてある値の大きさ（{d} バイト）より大きいので、やめました。";
    const file = Io.Dir.cwd().createFile(io, to, .{ .exclusive = true }) catch |e| {
        return why.fail(a, "{s}: {s}", .{ to, try why_zig.osError(a, e) });
    };
    defer file.close(io);
    var into: Into = .{
        .writer = .{ .vtable = &.{ .drain = Into.drain }, .buffer = &.{} },
        .io = io,
        .file = file,
        .size = d.asset.size,
        .told = told,
    };
    const sent = http.send(a, io, .{
        .url = url,
        // The bytes as the release has them: the SHA-256 is theirs.
        .headers = &.{.{ .name = "accept-encoding", .value = "identity" }},
        .user_agent = web.user_agent,
        .ca = web.ca,
        .timeout = download_timeout,
        .max_body = @intCast(d.asset.size + 1),
        .sink = &into.writer,
    });
    const res = sent catch |e| {
        if (into.file_error) |f| return why.fail(a, "{s}: {s}", .{ to, try why_zig.osError(a, f) });
        if (into.too_large or e == error.BodyTooLarge) return why.fail(a, larger, .{ url, d.asset.size });
        if (e == error.Canceled) return error.Canceled;
        if (e == error.OutOfMemory) return error.OutOfMemory;
        const text = try http.errorText(a, e);
        if (into.got > 0) {
            return why.fail(a, failed, .{ url, try std.fmt.allocPrint(a, "途中で切れました（{d} バイト）：{s}", .{ into.got, text }) });
        }
        return why.fail(a, failed, .{ url, text });
    };
    if (res.status == 404) return why.fail(a, "{s} がありません（404）。", .{url});
    if (res.status != 200) return why.fail(a, failed, .{ url, try std.fmt.allocPrint(a, "HTTP {d}", .{res.status}) });
    if (into.got != d.asset.size) {
        return why.fail(a, "{s} の大きさが {d} バイトで、決めてある値の {d} バイトと合いません。", .{ url, into.got, d.asset.size });
    }
    var digest: [Sha256.digest_length]u8 = undefined;
    into.hash.final(&digest);
    const hex = std.fmt.bytesToHex(digest, .lower);
    if (!std.mem.eql(u8, &hex, d.asset.sha256)) {
        return why.fail(a, "{s} の SHA-256 が 決めてある値と合いません（{s}、決めてある値は {s}）。", .{ url, &hex, d.asset.sha256 });
    }
}

fn u16At(b: []const u8, at: usize) u16 {
    return std.mem.readInt(u16, b[at..][0..2], .little);
}

fn u32At(b: []const u8, at: usize) u32 {
    return std.mem.readInt(u32, b[at..][0..4], .little);
}

/// Whether a name in an archive stays below where it is unpacked.
fn plain(name: []const u8) bool {
    if (name.len == 0 or name[0] == '/' or std.mem.findScalar(u8, name, '\\') != null) return false;
    // `Path::components` keeps a "." only at the start.
    if (std.mem.eql(u8, name, ".") or std.mem.startsWith(u8, name, "./")) return false;
    var parts = std.mem.splitScalar(u8, name, '/');
    while (parts.next()) |p| if (std.mem.eql(u8, p, "..")) return false;
    return true;
}

/// Unpacks `zip` into `into` (made here), without the one folder everything in it is in. For the archives named above,
/// whose bytes were checked: files stored or deflated, no links, no zip64, no encryption; anything else is refused.
fn unzip(a: Allocator, io: Io, zip: []const u8, into: []const u8, why: *Why) Error!void {
    unzipIn(a, io, zip, into, why) catch |e| switch (e) {
        error.Failed => return error.Failed,
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return why.fail(a, "{s}", .{try why_zig.osError(a, e)}),
    };
}

fn bad(a: Allocator, why: *Why, what: []const u8) error{ Failed, OutOfMemory } {
    return why.fail(a, "zip の形が正しくありません（{s}）", .{what});
}

fn unzipIn(a: Allocator, io: Io, zip: []const u8, into: []const u8, why: *Why) !void {
    const f = try Io.Dir.cwd().openFile(io, zip, .{});
    defer f.close(io);
    const len = (try f.stat(io)).size;
    var in_buffer: [64 * 1024]u8 = undefined;
    var reader = f.reader(io, &in_buffer);
    // The end record: 22 bytes and a comment of at most 64 KiB.
    const tail = try a.alloc(u8, @intCast(@min(len, 22 + 65_535)));
    try reader.seekTo(len - tail.len);
    try reader.interface.readSliceAll(tail);
    const end = end: {
        const at = std.mem.findLast(u8, tail, "PK\x05\x06") orelse return bad(a, why, "終わりの記録");
        if (at + 22 > tail.len) return bad(a, why, "終わりの記録");
        break :end tail[at..][0..22];
    };
    const count = u16At(end, 10);
    const size = u32At(end, 12);
    const start = u32At(end, 16);
    if (@as(u64, start) + size > len) return bad(a, why, "一覧の場所");
    const list = try a.alloc(u8, size);
    try reader.seekTo(start);
    try reader.interface.readSliceAll(list);
    try Io.Dir.cwd().createDir(io, into, .default_dir);
    const window = try a.alloc(u8, std.compress.flate.max_window_len);
    const chunk = try a.alloc(u8, 64 * 1024);
    var at: usize = 0;
    for (0..count) |_| {
        if (at + 46 > list.len or !std.mem.startsWith(u8, list[at..], "PK\x01\x02")) return bad(a, why, "一覧");
        const h = list[at..][0..46];
        const flags = u16At(h, 8);
        const method = u16At(h, 10);
        const packed_len = u32At(h, 20);
        const unpacked = u32At(h, 24);
        const name_len = u16At(h, 28);
        const extra = u16At(h, 30);
        const comment = u16At(h, 32);
        const mode = u32At(h, 38) >> 16;
        const local = u32At(h, 42);
        if (at + 46 + name_len > list.len) return bad(a, why, "名前");
        const name = list[at + 46 ..][0..name_len];
        if (!std.unicode.utf8ValidateSlice(name)) return bad(a, why, "名前");
        at += 46 + @as(usize, name_len) + extra + comment;
        if (!plain(name)) return bad(a, why, "名前");
        // Without the archive's one folder.
        const slash = std.mem.findScalar(u8, name, '/') orelse return bad(a, why, "フォルダー");
        const inner = name[slash + 1 ..];
        // "shell//x" would be at the root (Path::join).
        if (std.mem.startsWith(u8, inner, "/")) return bad(a, why, "名前");
        const to = try std.fmt.allocPrint(a, "{s}/{s}", .{ into, inner });
        if (std.mem.endsWith(u8, name, "/")) {
            try Io.Dir.cwd().createDirPath(io, to);
            continue;
        }
        const kind = mode & 0o170_000;
        if (flags & 1 != 0 or (method != 0 and method != 8) or (kind != 0 and kind != 0o100_000)) return bad(a, why, "種類");
        var head: [30]u8 = undefined;
        try reader.seekTo(local);
        try reader.interface.readSliceAll(&head);
        if (!std.mem.startsWith(u8, &head, "PK\x03\x04")) return bad(a, why, "ファイルの頭");
        try reader.seekTo(@as(u64, local) + 30 + u16At(&head, 26) + u16At(&head, 28));
        try Io.Dir.cwd().createDirPath(io, std.fs.path.dirname(to) orelse into);
        const out = try Io.Dir.cwd().createFile(io, to, .{ .exclusive = true });
        defer out.close(io);
        var limit_buffer: [4096]u8 = undefined;
        var limited = reader.interface.limited(.limited(packed_len), &limit_buffer);
        var decompress: std.compress.flate.Decompress = .init(&limited.interface, .raw, window);
        const body: *Io.Reader = if (method == 0) &limited.interface else &decompress.reader;
        var wrote: u64 = 0;
        while (true) {
            const n = body.readSliceShort(chunk) catch {
                if (method == 8) if (decompress.err) |e| return e;
                return reader.err orelse error.ReadFailed;
            };
            wrote += n;
            // One byte more than it says would be seen.
            if (wrote > unpacked) break;
            try out.writeStreamingAll(io, chunk[0..n]);
            if (n < chunk.len) break;
        }
        if (wrote != unpacked) return bad(a, why, "大きさ");
        try out.setPermissions(io, .fromMode(if (mode & 0o111 != 0) 0o755 else 0o644));
    }
}
