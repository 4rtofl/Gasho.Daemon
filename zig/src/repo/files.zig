// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The files of a session's folder, for the Gasho screen (files.rs): the entries of a folder in it, a file's text (or
//! an image's data), and a text file written back or made. Paths come from the session's folder ("src/app.ts") and
//! must stay in it once symbolic links are followed: a link that points outside the folder is listed, but neither read
//! nor written.
//!
//! Errors are error.Failed with the text in `why` (`Failed.error`); `write` sets `Why.conflict` in `Problem`.

const std = @import("std");
const Io = std.Io;
const Dir = std.Io.Dir;
const Allocator = std.mem.Allocator;
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const p = @import("../proto/protocol.zig");
const common = @import("common.zig");
const media = @import("media.zig");

/// Text larger than this is neither sent nor written.
pub const max_text_bytes: usize = 1024 * 1024;
/// Images up to this size are sent, to be shown.
pub const max_image_bytes: usize = 5 * 1024 * 1024;
/// The entries of one folder that are sent at most.
pub const max_entries: usize = 2000;
const max_path: usize = 4096;
/// The longest name of a file, in bytes, as file systems count them.
const max_name_bytes: usize = 255;
/// How much of a file is looked at for a NUL byte, which text files do not hold (as Git does).
const sniff_bytes: usize = 8000;
/// The `encoding` of a file.get that has the text's own encoding told.
const auto = "auto";

/// The encodings file.get reads a text in, by their names in the Encoding Standard.
pub const Encoding = enum {
    utf_8,
    shift_jis,
    euc_jp,
    utf_16le,
    utf_16be,

    pub fn name(e: Encoding) []const u8 {
        return switch (e) {
            .utf_8 => "UTF-8",
            .shift_jis => "Shift_JIS",
            .euc_jp => "EUC-JP",
            .utf_16le => "UTF-16LE",
            .utf_16be => "UTF-16BE",
        };
    }

    fn named(n: []const u8) ?Encoding {
        for (std.enums.values(Encoding)) |e| if (std.mem.eql(u8, e.name(), n)) return e;
        return null;
    }
};

/// Why something could not be done, for the person who asked. `conflict`: see write_file_at.
pub const Problem = struct {
    text: []const u8 = "",
    conflict: bool = false,
};

pub const Error = error{ Failed, OutOfMemory, Canceled };

fn fail(out: *Problem, text: []const u8) error{Failed} {
    out.* = .{ .text = text };
    return error.Failed;
}

fn failFmt(arena: Allocator, out: *Problem, comptime fmt: []const u8, args: anytype) error{ Failed, OutOfMemory } {
    out.* = .{ .text = try std.fmt.allocPrint(arena, fmt, args) };
    return error.Failed;
}

/// Images shown as pictures, by their extension. SVG is text, and is opened as text.
fn imageType(rel: []const u8) ?[]const u8 {
    const ext = media.extname(rel);
    const table = [_][2][]const u8{
        .{ ".png", "image/png" }, .{ ".jpg", "image/jpeg" },   .{ ".jpeg", "image/jpeg" },
        .{ ".gif", "image/gif" }, .{ ".webp", "image/webp" },  .{ ".avif", "image/avif" },
        .{ ".bmp", "image/bmp" }, .{ ".ico", "image/x-icon" },
    };
    for (table) |row| if (std.ascii.eqlIgnoreCase(ext, row[0])) return row[1];
    return null;
}

/// `Math.round(stats.mtimeMs)`.
pub fn mtimeMs(at: Io.Timestamp) i64 {
    const ns: i96 = at.nanoseconds;
    const abs: u96 = @intCast(if (ns < 0) -ns else ns);
    var ms = @as(f64, @floatFromInt(abs / std.time.ns_per_s)) * 1000.0 + @as(f64, @floatFromInt(abs % std.time.ns_per_s)) / 1e6;
    if (ns < 0) ms = -ms;
    // Math.round rounds halves up.
    // `as i64` saturates: a file system may hold any time.
    return std.math.lossyCast(i64, @floor(ms + 0.5));
}

/// Why `rel` cannot name something inside a session's folder, or null. "" is the folder itself.
pub fn relPathProblem(rel: []const u8) ?[]const u8 {
    if (util.jsLen(rel) > max_path or std.mem.findScalar(u8, rel, 0) != null) return "パスの指定が正しくありません。";
    if (rel.len == 0) return null;
    const outside = "セッションのフォルダーの中のパスを指定してください。";
    if (rel[0] == '/') return outside;
    var it = std.mem.splitScalar(u8, rel, '/');
    while (it.next()) |part| {
        if (part.len == 0 or std.mem.eql(u8, part, ".") or std.mem.eql(u8, part, "..")) return outside;
    }
    return null;
}

/// Whether `name` has a control character (Cc).
pub fn hasControl(name: []const u8) bool {
    var it: std.unicode.Utf8Iterator = .{ .bytes = name, .i = 0 };
    while (it.nextCodepoint()) |c| if (c < 0x20 or (c >= 0x7f and c <= 0x9f)) return true;
    return false;
}

/// Why `name` cannot be the name of a new file, or null.
pub fn fileNameProblem(name: []const u8) ?[]const u8 {
    if (name.len == 0) return "ファイルの名前を入れてください。";
    if (!std.mem.eql(u8, name, js.trim(name))) return "ファイルの名前の前後に空白は使えません。";
    if (std.mem.eql(u8, name, ".") or std.mem.eql(u8, name, "..") or std.mem.findScalar(u8, name, '/') != null) return "この名前は使えません。";
    if (hasControl(name)) return "ファイルの名前に改行や制御文字は使えません。";
    if (name.len > max_name_bytes) return "ファイルの名前が長すぎます。";
    return null;
}

/// The name of the path as `rel || "."`.
fn shown(rel: []const u8) []const u8 {
    return if (rel.len == 0) "." else rel;
}

/// Why `rel` could not be reached, in words.
fn accessError(arena: Allocator, e: anyerror, rel: []const u8) Allocator.Error![]const u8 {
    return switch (common.errnoOf(e) orelse .SUCCESS) {
        .NOENT, .NOTDIR => std.fmt.allocPrint(arena, "見つかりません：{s}", .{shown(rel)}),
        .ACCES, .PERM => std.fmt.allocPrint(arena, "読む権限がありません：{s}", .{shown(rel)}),
        .LOOP => std.fmt.allocPrint(arena, "リンクがループしています：{s}", .{rel}),
        else => std.fmt.allocPrint(arena, "読めませんでした：{s}", .{try common.osError(arena, e)}),
    };
}

/// Why a file could not be written, in words.
fn writeError(arena: Allocator, e: anyerror, rel: []const u8) Allocator.Error![]const u8 {
    return switch (common.errnoOf(e) orelse .SUCCESS) {
        .ACCES, .PERM => std.fmt.allocPrint(arena, "書き込む権限がありません：{s}", .{rel}),
        .ROFS => std.fmt.allocPrint(arena, "読み取り専用のファイルシステムです：{s}", .{rel}),
        .NOSPC, .DQUOT => "ディスクの空きが足りません。",
        .ISDIR => std.fmt.allocPrint(arena, "フォルダーです：{s}", .{rel}),
        else => std.fmt.allocPrint(arena, "保存できませんでした：{s}", .{try common.osError(arena, e)}),
    };
}

const Located = struct {
    /// Where `rel` really is, with symbolic links followed.
    real: []const u8,
    /// The session's folder itself.
    base: []const u8,
};

/// Where `rel` really is inside the session's folder `root`. Something that is not there, or that is outside the
/// folder, is an error.
fn locate(arena: Allocator, io: Io, root: []const u8, rel: []const u8, out: *Problem) Error!Located {
    if (relPathProblem(rel)) |problem| return fail(out, problem);
    const base = fs.canonicalize(arena, io, root) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return failFmt(arena, out, "セッションのフォルダーがありません：{s}", .{root}),
    };
    const target = if (rel.len == 0) base else try std.fs.path.join(arena, &.{ base, rel });
    const real = fs.canonicalize(arena, io, target) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return fail(out, try accessError(arena, e, rel)),
    };
    if (!try util.isInside(arena, real, base)) return fail(out, "セッションのフォルダーの外を指すリンクは開けません。");
    return .{ .real = real, .base = base };
}

pub fn sha256(arena: Allocator, bytes: []const u8) Allocator.Error![]const u8 {
    var digest: [32]u8 = undefined;
    std.crypto.hash.sha2.Sha256.hash(bytes, &digest, .{});
    return arena.dupe(u8, &std.fmt.bytesToHex(digest, .lower));
}

/// The first `max` bytes of a file (all of it, when it is smaller).
fn readUpTo(arena: Allocator, io: Io, file: []const u8, max: usize) ![]u8 {
    const f = try Dir.cwd().openFile(io, file, .{});
    defer f.close(io);
    var buffer: [4096]u8 = undefined;
    var reader = f.readerStreaming(io, &buffer);
    var bytes: std.ArrayList(u8) = .empty;
    reader.interface.appendRemaining(arena, &bytes, .limited(max)) catch |e| switch (e) {
        error.StreamTooLong => return bytes.items[0..@min(max, bytes.items.len)],
        error.ReadFailed => return reader.err.?,
        error.OutOfMemory => return error.OutOfMemory,
    };
    return bytes.items;
}

/// Whether the start of `bytes` holds a NUL byte (sniff_bytes).
fn hasNul(bytes: []const u8) bool {
    return std.mem.findScalar(u8, bytes[0..@min(bytes.len, sniff_bytes)], 0) != null;
}

/// The text of a UTF-8 file, its byte order mark kept; null for a binary file or one in another encoding (decode).
pub fn decodeText(bytes: []const u8) ?[]const u8 {
    if (hasNul(bytes)) return null;
    return if (std.unicode.utf8ValidateSlice(bytes)) bytes else null;
}

const Decoded = struct {
    text: []const u8,
    encoding: Encoding,
    /// The file is the UTF-8 text told, so that saving it keeps what was not edited.
    utf_8: bool,
};

/// The encoding that file.get's `encoding` names; null to have the text's own told.
fn encodingAsked(arena: Allocator, n: []const u8, out: *Problem) error{ Failed, OutOfMemory }!?Encoding {
    if (std.mem.eql(u8, n, auto)) return null;
    return Encoding.named(n) orelse failFmt(arena, out, "この文字コードでは読めません：{s}", .{n});
}

const Guess = struct { encoding: Encoding, sure: bool };

const Chunk = union(enum) { valid: usize, invalid: usize, cut: usize };

/// The next part of `bytes` from `i`: a valid character, an invalid sequence (the maximal part of one, as
/// utf8_chunks), or a character cut off by the end.
fn nextChunk(bytes: []const u8, i: usize) Chunk {
    const lead = bytes[i];
    if (lead < 0x80) return .{ .valid = 1 };
    var lo: u8 = 0x80;
    var hi: u8 = 0xbf;
    const need: usize = switch (lead) {
        0xc2...0xdf => 1,
        0xe0 => blk: {
            lo = 0xa0;
            break :blk 2;
        },
        0xe1...0xec, 0xee, 0xef => 2,
        0xed => blk: {
            hi = 0x9f;
            break :blk 2;
        },
        0xf0 => blk: {
            lo = 0x90;
            break :blk 3;
        },
        0xf1...0xf3 => 3,
        0xf4 => blk: {
            hi = 0x8f;
            break :blk 3;
        },
        else => return .{ .invalid = 1 },
    };
    var n: usize = 1;
    while (n <= need) : (n += 1) {
        if (i + n >= bytes.len) return .{ .cut = n };
        const b = bytes[i + n];
        if (b < lo or b > hi) return .{ .invalid = n };
        lo = 0x80;
        hi = 0xbf;
    }
    return .{ .valid = need + 1 };
}

/// Whether a text that is not UTF-8 is one broken in a few places, as a log cut within a character: some of these are
/// right in Shift_JIS as well. `bytes` has more than 8 bytes of characters beyond ASCII for each of the places.
fn isBrokenUtf8(bytes: []const u8) bool {
    var beyond_ascii: usize = 0;
    var broken: usize = 0;
    var i: usize = 0;
    while (i < bytes.len) switch (nextChunk(bytes, i)) {
        .valid => |n| {
            if (n > 1) beyond_ascii += n;
            i += n;
        },
        .invalid, .cut => |n| {
            broken += 1;
            i += n;
        },
    };
    return beyond_ascii > 8 * broken;
}

/// Whether `text` holds none of the control characters that a binary file does and few texts have (but for the Ctrl+Z
/// that DOS ended a text with).
fn hasOnlyText(text_in: []const u8) bool {
    const text = if (std.mem.endsWith(u8, text_in, "\x1a")) text_in[0 .. text_in.len - 1] else text_in;
    for (text) |b| {
        const control = b < 0x20 or b == 0x7f;
        if (control and b != '\t' and b != '\n' and b != '\r' and b != 0x0c and b != 0x1b) return false;
    }
    return true;
}

/// The encoding of a text that is not UTF-8, and whether it is sure of it (the text has UTF-16's byte order mark).
fn detect(bytes: []const u8) ?Guess {
    if (std.mem.startsWith(u8, bytes, "\xff\xfe")) return .{ .encoding = .utf_16le, .sure = true };
    if (std.mem.startsWith(u8, bytes, "\xfe\xff")) return .{ .encoding = .utf_16be, .sure = true };
    // The others have the control characters as the same bytes. The guess is slow: a binary file is told without it.
    if (!hasOnlyText(bytes) or isBrokenUtf8(bytes)) return null;
    var len: usize = 0;
    const ptr = gs_encoding_guess(bytes.ptr, bytes.len, &len);
    const guess = Encoding.named(ptr[0..len]) orelse return null;
    return .{ .encoding = guess, .sure = false };
}

extern fn gs_encoding_guess(ptr: [*]const u8, len: usize, out_len: *usize) [*]const u8;
extern fn gs_encoding_decode(label: [*]const u8, label_len: usize, ptr: [*]const u8, len: usize, out_len: *usize, broken: *bool) ?[*]u8;
extern fn gs_free(ptr: ?[*]u8, len: usize) void;

const replacement = "\u{fffd}";

/// The text of a file read in `encoding`, what is not in it as U+FFFD; or, when it is null, in the encoding the text is
/// in. Null for what is not a text (in that encoding, or in any of them).
fn decode(arena: Allocator, bytes: []const u8, encoding_asked: ?Encoding) Allocator.Error!?Decoded {
    if (encoding_asked == null or encoding_asked.? == .utf_8) {
        if (decodeText(bytes)) |text| return .{ .text = text, .encoding = .utf_8, .utf_8 = true };
    }
    const found: Guess = if (encoding_asked) |e| .{ .encoding = e, .sure = true } else detect(bytes) orelse return null;
    const label = found.encoding.name();
    var len: usize = 0;
    var broken = false;
    const made = gs_encoding_decode(label.ptr, label.len, bytes.ptr, bytes.len, &len, &broken) orelse return null;
    defer gs_free(made, len);
    const text = try arena.dupe(u8, made[0..len]);
    const is_text = if (hasOnlyText(text))
        found.sure or !broken
    else blk: {
        // A text may hold other control characters, as one in UTF-8 may: it is in the encoding, but for its ends,
        // which may be cut within a character, and a few places.
        var within: []const u8 = text;
        while (std.mem.startsWith(u8, within, replacement)) within = within[replacement.len..];
        while (std.mem.endsWith(u8, within, replacement)) within = within[0 .. within.len - replacement.len];
        const not_in_it = std.mem.count(u8, within, replacement);
        const chars = std.unicode.utf8CountCodepoints(text) catch 0;
        break :blk found.sure and !hasNul(text) and not_in_it * 100 <= chars;
    };
    if (!is_text) return null;
    return .{ .text = text, .encoding = found.encoding, .utf_8 = false };
}

/// Whether a file that starts with `bytes` is a UTF-8 text as far as they go; `cut`: it goes on after them, maybe
/// within a character.
fn isUtf8(bytes: []const u8, cut: bool) bool {
    if (hasNul(bytes)) return false;
    var i: usize = 0;
    while (i < bytes.len) switch (nextChunk(bytes, i)) {
        .valid => |n| i += n,
        .invalid => return false,
        .cut => return cut,
    };
    return true;
}

// ---- names in the order of `localeCompare(b, "en", { numeric: true })` ----

/// A unit of a name as the collation compares it first: its group (blanks, punctuation and symbols, digits, letters,
/// other scripts), then a run of digits by its value (how many digits it has without its leading zeros, then those
/// digits), or a character by its place in its group.
const Unit = struct {
    group: u8,
    len: usize = 0,
    key: u32 = 0,
    value: []const u8 = "",

    fn order(a: Unit, b: Unit) std.math.Order {
        var o = std.math.order(a.group, b.group);
        if (o != .eq) return o;
        o = std.math.order(a.len, b.len);
        if (o != .eq) return o;
        o = std.math.order(a.key, b.key);
        if (o != .eq) return o;
        return std.mem.order(u8, a.value, b.value);
    }
};

/// The ASCII punctuation and symbols in the order of the Unicode collation (CLDR root), before the digits.
const punctuation = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
const digits_group: u8 = 3;

extern fn gs_char_lower(c: u32) u32;
extern fn gs_char_flags(c: u32) u8;

const Chars = struct {
    bytes: []const u8,
    i: usize = 0,

    fn next(c: *Chars) ?u21 {
        if (c.i >= c.bytes.len) return null;
        const n = std.unicode.utf8ByteSequenceLength(c.bytes[c.i]) catch 1;
        if (c.i + n > c.bytes.len) {
            c.i = c.bytes.len;
            return 0xfffd;
        }
        const ch = std.unicode.utf8Decode(c.bytes[c.i..][0..n]) catch 0xfffd;
        c.i += n;
        return ch;
    }
};

/// The next unit of the name, or null at its end.
fn nextUnit(c: *Chars) ?Unit {
    while (true) {
        const start = c.i;
        const ch = c.next() orelse return null;
        if (ch >= '0' and ch <= '9') {
            while (c.i < c.bytes.len and std.ascii.isDigit(c.bytes[c.i])) c.i += 1;
            var run = c.bytes[start..c.i];
            while (run.len > 0 and run[0] == '0') run = run[1..];
            return .{ .group = digits_group, .len = run.len, .value = run };
        }
        // Ignored by the collation.
        if (ch < 0x20 or (ch >= 0x7f and ch <= 0x9f)) continue;
        if (js.isSpace(ch)) return .{ .group = 0, .key = ch };
        if (ch < 0x80) {
            if (std.mem.findScalar(u8, punctuation, @intCast(ch))) |i| return .{ .group = 1, .key = @intCast(i) };
            if (std.ascii.isAlphabetic(@intCast(ch))) return .{ .group = 4, .key = std.ascii.toLower(@intCast(ch)) };
            return .{ .group = 2, .key = ch };
        }
        // Other scripts after the Latin letters, by their lower case.
        return .{ .group = 5, .key = gs_char_lower(ch) };
    }
}

fn nextAlphabetic(c: *Chars) ?bool {
    while (c.next()) |ch| {
        const flags = gs_char_flags(ch);
        if (flags & 1 != 0) return flags & 2 != 0;
    }
    return null;
}

/// `a.localeCompare(b, "en", { numeric: true })`: by the letters and the values of numbers first, then lower case
/// before upper case. Letters outside ASCII are only near what the collation does.
pub fn localeCompare(a: []const u8, b: []const u8) std.math.Order {
    var x: Chars = .{ .bytes = a };
    var y: Chars = .{ .bytes = b };
    while (true) {
        const u = nextUnit(&x);
        const v = nextUnit(&y);
        if (u == null and v == null) break;
        if (u == null) return .lt;
        if (v == null) return .gt;
        const o = Unit.order(u.?, v.?);
        if (o != .eq) return o;
    }
    x = .{ .bytes = a };
    y = .{ .bytes = b };
    while (true) {
        const u = nextAlphabetic(&x);
        const v = nextAlphabetic(&y);
        if (u == null and v == null) return .eq;
        if (u == null) return .lt;
        if (v == null) return .gt;
        if (u.? != v.?) return if (v.?) .lt else .gt;
    }
}

/// JavaScript compares strings by their UTF-16 code units.
fn utf16Order(a: []const u8, b: []const u8) std.math.Order {
    var x: Chars = .{ .bytes = a };
    var y: Chars = .{ .bytes = b };
    while (true) {
        const u = x.next();
        const v = y.next();
        if (u == null and v == null) return .eq;
        if (u == null) return .lt;
        if (v == null) return .gt;
        if (u.? != v.?) {
            const hi_u: u32 = if (u.? >= 0x10000) 0xd800 + ((u.? - 0x10000) >> 10) else u.?;
            const hi_v: u32 = if (v.? >= 0x10000) 0xd800 + ((v.? - 0x10000) >> 10) else v.?;
            if (hi_u != hi_v) return std.math.order(hi_u, hi_v);
            return std.math.order(u.?, v.?);
        }
    }
}

/// Folders first, then by name (numbers in names by their value: "2" before "10").
pub fn byKindThenName(a_name: []const u8, a_dir: bool, b_name: []const u8, b_dir: bool) std.math.Order {
    if (a_dir != b_dir) return if (a_dir) .lt else .gt;
    const o = localeCompare(a_name, b_name);
    return if (o != .eq) o else utf16Order(a_name, b_name);
}

const Found = struct { name: []const u8, kind: Io.File.Kind };

fn foundLess(_: void, a: Found, b: Found) bool {
    return byKindThenName(a.name, a.kind == .directory, b.name, b.kind == .directory) == .lt;
}

fn entryLess(_: void, a: p.DirEntry, b: p.DirEntry) bool {
    return byKindThenName(a.name, a.kind == .dir, b.name, b.kind == .dir) == .lt;
}

/// An entry of a folder: what it is, or for a link, what it points to (and whether that is outside `base`).
fn describe(arena: Allocator, io: Io, dir: []const u8, name: []const u8, kind: Io.File.Kind, base: []const u8) Error!p.DirEntry {
    const full = try std.fs.path.join(arena, &.{ dir, name });
    if (kind == .sym_link) {
        const broken: p.DirEntry = .{ .name = name, .kind = .other, .link = true };
        const real = fs.canonicalize(arena, io, full) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            // A broken link, or one that loops.
            else => return broken,
        };
        const st = Dir.cwd().statFile(io, real, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return broken,
        };
        const what: p.DirEntryKind = switch (st.kind) {
            .directory => .dir,
            .file => .file,
            else => .other,
        };
        // What is outside the folder is not looked into: only whether it is a folder or a file.
        if (!try util.isInside(arena, real, base)) return .{ .name = name, .kind = what, .link = true, .outside = true };
        const file = what == .file;
        return .{
            .name = name,
            .kind = what,
            .link = true,
            .size = if (file) @intCast(st.size) else null,
            .mtime = if (file) mtimeMs(st.mtime) else null,
        };
    }
    switch (kind) {
        .directory => return .{ .name = name, .kind = .dir },
        .file => {
            const st: ?Dir.Stat = Dir.cwd().statFile(io, full, .{}) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => null,
            };
            return .{
                .name = name,
                .kind = .file,
                .size = if (st) |s| @intCast(s.size) else null,
                .mtime = if (st) |s| mtimeMs(s.mtime) else null,
            };
        },
        else => return .{ .name = name, .kind = .other },
    }
}

/// The entries of the folder `rel` inside the session's folder `root` (see DirListing). In `arena`.
pub fn listDir(arena: Allocator, io: Io, root: []const u8, rel: []const u8, out: *Problem) Error!p.DirListing {
    const at = try locate(arena, io, root, rel, out);
    var d = Dir.cwd().openDir(io, at.real, .{ .iterate = true }) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        error.NotDir => return failFmt(arena, out, "フォルダーではありません：{s}", .{rel}),
        else => return fail(out, try accessError(arena, e, rel)),
    };
    defer d.close(io);
    var found: std.ArrayList(Found) = .empty;
    var it = d.iterate();
    while (it.next(io) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return fail(out, try accessError(arena, e, rel)),
    }) |entry| {
        // Not listed: Git's own data.
        if (std.mem.eql(u8, entry.name, ".git")) continue;
        const name = try common.lossy(arena, try arena.dupe(u8, entry.name));
        var kind = entry.kind;
        if (kind == .unknown) {
            const st = d.statFile(io, entry.name, .{ .follow_symlinks = false }) catch |e| switch (e) {
                error.Canceled => return error.Canceled,
                else => continue,
            };
            kind = st.kind;
        }
        try found.append(arena, .{ .name = name, .kind = kind });
    }
    // A huge folder is cut before anything in it is looked at; a link sorts as a file until it is.
    std.mem.sort(Found, found.items, {}, foundLess);
    const truncated = found.items.len > max_entries;
    const taken = found.items[0..@min(found.items.len, max_entries)];
    const entries = try arena.alloc(p.DirEntry, taken.len);
    for (taken, entries) |f, *e| e.* = try describe(arena, io, at.real, f.name, f.kind, at.base);
    std.mem.sort(p.DirEntry, entries, {}, entryLess);
    return .{ .path = rel, .entries = entries, .truncated = truncated };
}

/// Whether this process may write `file` (`fs.access(file, W_OK)`).
fn writable(arena: Allocator, file: []const u8) Allocator.Error!bool {
    const c = try arena.dupeSentinel(u8, file, 0);
    return std.c.access(c.ptr, std.c.W_OK) == 0;
}

/// The file `rel` inside the session's folder `root` (see FileContent), its text read in `encoding` (file.get's).
/// Without one, only a UTF-8 text is told, as to the apps from before there were any.
pub fn readFileAt(arena: Allocator, io: Io, root: []const u8, rel: []const u8, encoding: ?[]const u8, out: *Problem) Error!p.FileContent {
    if (rel.len == 0) return fail(out, "ファイルを指定してください。");
    const asked: ??Encoding = if (encoding) |n| try encodingAsked(arena, n, out) else null;
    const at = try locate(arena, io, root, rel, out);
    const st = Dir.cwd().statFile(io, at.real, .{}) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => return fail(out, try accessError(arena, e, rel)),
    };
    if (st.kind == .directory) return failFmt(arena, out, "フォルダーです：{s}", .{rel});
    // A FIFO or a device would block, or never end.
    if (st.kind != .file) return failFmt(arena, out, "ふつうのファイルではないので、開けません：{s}", .{rel});
    const mime = imageType(rel);
    const limit = if (mime != null) max_image_bytes else max_text_bytes;
    var known: p.FileContent = .{
        .mtime = mtimeMs(st.mtime),
        .path = rel,
        .size = @intCast(st.size),
        .writable = try writable(arena, at.real),
    };
    if (st.size > limit) {
        known.too_large = true;
        return known;
    }
    // One byte more than allowed tells a file that grew meanwhile.
    const bytes = readUpTo(arena, io, at.real, limit + 1) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Canceled => return error.Canceled,
        else => return fail(out, try accessError(arena, e, rel)),
    };
    known.size = @intCast(bytes.len);
    if (bytes.len > limit) {
        known.too_large = true;
        return known;
    }
    known.hash = try sha256(arena, bytes);
    if (mime) |m| {
        const data = try arena.alloc(u8, std.base64.standard.Encoder.calcSize(bytes.len));
        known.image = .{ .mime = m, .data = std.base64.standard.Encoder.encode(data, bytes) };
        return known;
    }
    const want = asked orelse {
        if (decodeText(bytes)) |text| known.text = text else known.binary = true;
        return known;
    };
    if (try decode(arena, bytes, want)) |got| {
        known.text = got.text;
        known.encoding = got.encoding.name();
        known.writable = known.writable and got.utf_8;
    } else known.binary = true;
    return known;
}

/// Writes `content` as UTF-8 to the file `rel` inside the session's folder `root`. With `base_hash`, only while the
/// file still holds what had that hash: otherwise it changed since it was read (Claude may have edited it), nothing is
/// written, and `conflict` says so. With `create`, makes a new file in a folder that is there, and never overwrites.
/// An existing file is written in place, so it keeps its permissions (and stays the file its links point to); one that
/// is not a UTF-8 text is not written over.
pub fn writeFileAt(arena: Allocator, io: Io, root: []const u8, rel: []const u8, content: []const u8, base_hash: ?[]const u8, create: bool, out: *Problem) Error!p.FileStamp {
    if (rel.len == 0) return fail(out, "ファイルを指定してください。");
    if (relPathProblem(rel)) |problem| return fail(out, problem);
    if (content.len > max_text_bytes) return failFmt(arena, out, "{d}MB より大きいファイルは保存できません。", .{max_text_bytes / 1024 / 1024});
    const target = if (create) blk: {
        const slash = std.mem.findScalarLast(u8, rel, '/');
        const parent = if (slash) |i| rel[0..i] else "";
        const name = if (slash) |i| rel[i + 1 ..] else rel;
        if (fileNameProblem(name)) |problem| return fail(out, problem);
        const at = try locate(arena, io, root, parent, out);
        const target = try std.fs.path.join(arena, &.{ at.real, name });
        // create_new (O_EXCL): fails on anything already there, a link included (even a broken one).
        makeNew(io, target, content) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            error.PathAlreadyExists => return failFmt(arena, out, "同じ名前のファイルかフォルダーが、すでにあります：{s}", .{rel}),
            error.NotDir => return failFmt(arena, out, "フォルダーではありません：{s}", .{parent}),
            else => return fail(out, try writeError(arena, e, rel)),
        };
        break :blk target;
    } else blk: {
        const at = try locate(arena, io, root, rel, out);
        const st = Dir.cwd().statFile(io, at.real, .{}) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return failFmt(arena, out, "見つかりません：{s}", .{rel}),
        };
        if (st.kind == .directory) return failFmt(arena, out, "フォルダーです：{s}", .{rel});
        if (st.kind != .file) return failFmt(arena, out, "ふつうのファイルではないので、保存できません：{s}", .{rel});
        const now = readUpTo(arena, io, at.real, max_text_bytes + 1) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Canceled => return error.Canceled,
            else => return fail(out, try accessError(arena, e, rel)),
        };
        if (base_hash) |hash| {
            if (!std.mem.eql(u8, try sha256(arena, now), hash)) {
                out.* = .{ .text = "このファイルは、開いたあとで変更されています。", .conflict = true };
                return error.Failed;
            }
        }
        if (!isUtf8(now, now.len > max_text_bytes)) return failFmt(arena, out, "UTF-8 のテキストではないので、保存できません：{s}", .{rel});
        fs.write(io, at.real, content, .{ .mode = 0o666 }) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => return fail(out, try writeError(arena, e, rel)),
        };
        break :blk at.real;
    };
    const mtime = if (Dir.cwd().statFile(io, target, .{})) |st| mtimeMs(st.mtime) else |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => Io.Clock.real.now(io).toMilliseconds(),
    };
    return .{ .hash = try sha256(arena, content), .size = @intCast(content.len), .mtime = mtime };
}

fn makeNew(io: Io, target: []const u8, content: []const u8) !void {
    try fs.write(io, target, content, .{ .mode = 0o666, .exclusive = true });
}

// ---- tests ----------------------------------------------------------------------------------------------------------

const testing = std.testing;
const t = @import("testing.zig");

test "names in the order of locale compare" {
    var v = [_][]const u8{ "b", "B", "a10", "a2", "_x", "-y", ".z", "Z", "a", "1", "10", "2", "a.b", "a-b", "ab" };
    std.mem.sort([]const u8, &v, {}, struct {
        fn less(_: void, a: []const u8, b: []const u8) bool {
            return byKindThenName(a, false, b, false) == .lt;
        }
    }.less);
    const want = [_][]const u8{ "_x", "-y", ".z", "1", "2", "10", "a", "a-b", "a.b", "a2", "a10", "ab", "b", "B", "Z" };
    for (want, v) |w, got| try testing.expectEqualStrings(w, got);
}

test "paths and names" {
    try testing.expectEqual(@as(?[]const u8, null), relPathProblem(""));
    try testing.expectEqual(@as(?[]const u8, null), relPathProblem("src/a.ts"));
    for ([_][]const u8{ "/etc", "a/../b", "a//b", "./a", "a/" }) |bad| {
        try testing.expectEqualStrings("セッションのフォルダーの中のパスを指定してください。", relPathProblem(bad).?);
    }
    try testing.expectEqualStrings("パスの指定が正しくありません。", relPathProblem("a\x00b").?);
    try testing.expectEqualStrings("ファイルの名前の前後に空白は使えません。", fileNameProblem(" a").?);
    try testing.expectEqualStrings("ファイルの名前に改行や制御文字は使えません。", fileNameProblem("a\nb").?);
    try testing.expectEqualStrings("ファイルの名前が長すぎます。", fileNameProblem(t.repeat("あ", 86)).?);
    try testing.expectEqual(@as(?[]const u8, null), fileNameProblem("a.txt"));
    try testing.expectEqualStrings("\u{feff}hi", decodeText("\xef\xbb\xbfhi").?);
    try testing.expectEqual(@as(?[]const u8, null), decodeText("a\x00b"));
    try testing.expectEqual(@as(?[]const u8, null), decodeText("\xff"));
}

fn expectProblem(want: []const u8, r: anytype, out: *const Problem) !void {
    try testing.expectError(error.Failed, r);
    try testing.expectEqualStrings(want, out.text);
}

fn names(a: Allocator, l: p.DirListing) ![]const []const u8 {
    const out = try a.alloc([]const u8, l.entries.len);
    for (l.entries, out) |e, *n| n.* = e.name;
    return out;
}

fn find(l: p.DirListing, name: []const u8) p.DirEntry {
    for (l.entries) |e| if (std.mem.eql(u8, e.name, name)) return e;
    unreachable;
}

test "lists reads and writes inside the folder" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    const io = env.io;
    const root = try env.path("root");
    try env.dir("root/src/sub");
    try env.dir("root/.git");
    try env.file("root/src/a.ts", "export {};\n");
    try env.file("root/README.md", "hi");
    try env.file("root/bin", "a\x00b");
    try env.file("root/p.png", "\x89PNG");
    try env.file("secret", "no");
    try env.link(try env.path("secret"), "root/out");
    try env.link("src", "root/in");
    try env.link("nowhere", "root/broken");
    var why: Problem = .{};

    const l = try listDir(a, io, root, "", &why);
    try t.expectStrings(&.{ "in", "src", "bin", "broken", "out", "p.png", "README.md" }, try names(a, l));
    const out = find(l, "out");
    try testing.expectEqual(p.DirEntryKind.file, out.kind);
    try testing.expectEqual(@as(?bool, true), out.link);
    try testing.expectEqual(@as(?bool, true), out.outside);
    try testing.expectEqual(@as(?p.Int, null), out.size);
    const broken = find(l, "broken");
    try testing.expectEqual(p.DirEntryKind.other, broken.kind);
    try testing.expectEqual(@as(?bool, true), broken.link);
    try t.expectStrings(&.{ "sub", "a.ts" }, try names(a, try listDir(a, io, root, "in", &why)));
    try expectProblem("フォルダーではありません：README.md", listDir(a, io, root, "README.md", &why), &why);
    try expectProblem("見つかりません：nope", listDir(a, io, root, "nope", &why), &why);
    try expectProblem("セッションのフォルダーの外を指すリンクは開けません。", readFileAt(a, io, root, "out", null, &why), &why);

    const f = try readFileAt(a, io, root, "src/a.ts", null, &why);
    try testing.expectEqualStrings("export {};\n", f.text.?);
    try testing.expectEqual(@as(i64, 11), f.size);
    try testing.expect(f.writable);
    try testing.expectEqualStrings(try sha256(a, "export {};\n"), f.hash.?);
    try testing.expectEqual(@as(?bool, true), (try readFileAt(a, io, root, "bin", null, &why)).binary);
    try testing.expectEqualStrings("iVBORw==", (try readFileAt(a, io, root, "p.png", null, &why)).image.?.data);
    try expectProblem("フォルダーです：src", readFileAt(a, io, root, "src", null, &why), &why);

    const hash = f.hash.?;
    const w = try writeFileAt(a, io, root, "src/a.ts", "x", hash, false, &why);
    try testing.expectEqual(@as(i64, 1), w.size);
    try testing.expectEqualStrings(try sha256(a, "x"), w.hash);
    try testing.expectError(error.Failed, writeFileAt(a, io, root, "src/a.ts", "y", hash, false, &why));
    try testing.expect(why.conflict);
    _ = try writeFileAt(a, io, root, "src/new.txt", "n", null, true, &why);
    try testing.expectEqualStrings("n", try env.read("root/src/new.txt"));
    try expectProblem("同じ名前のファイルかフォルダーが、すでにあります：src/new.txt", writeFileAt(a, io, root, "src/new.txt", "n", null, true, &why), &why);
    try expectProblem("フォルダーではありません：README.md", writeFileAt(a, io, root, "README.md/x", "n", null, true, &why), &why);
    try expectProblem("見つかりません：nope.txt", writeFileAt(a, io, root, "nope.txt", "n", null, false, &why), &why);
}

const encoded_text = "名前,住所\r\n山田,東京都\r\n";

/// `text` as a file in `encoding` holds it, with a byte order mark in UTF-16.
fn encoded(a: Allocator, text: []const u8, encoding: []const u8) ![]const u8 {
    if (std.mem.eql(u8, encoding, "UTF-16LE") or std.mem.eql(u8, encoding, "UTF-16BE")) {
        const units = try std.unicode.utf8ToUtf16LeAlloc(a, try std.mem.concat(a, u8, &.{ "\u{feff}", text }));
        const out = std.mem.sliceAsBytes(units);
        const bytes = try a.dupe(u8, out);
        if (std.mem.eql(u8, encoding, "UTF-16BE")) {
            var i: usize = 0;
            while (i + 1 < bytes.len) : (i += 2) std.mem.swap(u8, &bytes[i], &bytes[i + 1]);
        }
        return bytes;
    }
    // Through `iconv`, into a file: the output of a command read by util.run is made UTF-8.
    var env = try t.Env.init("gasho-iconv-");
    defer env.deinit();
    try env.file("in", text);
    var failure: util.RunError = .{};
    _ = try util.run(a, testing.io, "iconv", &.{ "-f", "UTF-8", "-t", encoding, "-o", try env.path("out"), try env.path("in") }, .{}, &failure);
    return a.dupe(u8, try env.read("out"));
}

fn folder(env: *t.Env, files_: []const [2][]const u8) !void {
    for (files_) |f| try env.file(f[0], f[1]);
}

fn read(env: *t.Env, rel: []const u8, encoding: ?[]const u8) !p.FileContent {
    var why: Problem = .{};
    return readFileAt(env.arena.allocator(), env.io, env.root, rel, encoding, &why);
}

test "a japanese text in another encoding is told in utf 8 with the name of its encoding" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    const cases = [_][3][]const u8{
        .{ "\x93\xfa\x96\x7b\x8c\xea", "Shift_JIS", "日本語" },
        .{ "\xc6\xfc\xcb\xdc\xb8\xec", "EUC-JP", "日本語" },
        .{ "\xff\xfe\xe5\x65\x2c\x67\x9e\x8a", "UTF-16LE", "\u{feff}日本語" },
        .{ "\xfe\xff\x65\xe5\x67\x2c\x8a\x9e", "UTF-16BE", "\u{feff}日本語" },
        // The Ctrl+Z that DOS ended a text with.
        .{ "\x93\xfa\x96\x7b\x8c\xea\r\n\x1a", "Shift_JIS", "日本語\r\n\x1a" },
    };
    for (cases) |c| {
        try env.file("a.txt", c[0]);
        const f = try read(&env, "a.txt", "auto");
        try testing.expectEqualStrings(c[2], f.text.?);
        try testing.expectEqualStrings(c[1], f.encoding.?);
        try testing.expectEqual(@as(?bool, null), f.binary);
        try testing.expectEqual(@as(i64, @intCast(c[0].len)), f.size);
        // Of the bytes as they are in the file.
        try testing.expectEqualStrings(try sha256(a, c[0]), f.hash.?);
    }
    for ([_][]const u8{ "Shift_JIS", "EUC-JP", "UTF-16LE", "UTF-16BE" }) |encoding| {
        try env.file("a.csv", try encoded(a, encoded_text, encoding));
        const f = try read(&env, "a.csv", "auto");
        try testing.expectEqualStrings(encoding, f.encoding.?);
        var text = f.text.?;
        if (std.mem.startsWith(u8, text, "\u{feff}")) text = text[3..];
        try testing.expectEqualStrings(encoded_text, text);
    }
}

test "a text is read in the encoding asked for" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    // Without a byte order mark, UTF-16 is not told by itself.
    try env.file("sjis.csv", try encoded(a, encoded_text, "Shift_JIS"));
    try env.file("utf16.csv", (try encoded(a, encoded_text, "UTF-16LE"))[2..]);
    inline for (.{ .{ "sjis.csv", "Shift_JIS" }, .{ "utf16.csv", "UTF-16LE" } }) |c| {
        const f = try read(&env, c[0], c[1]);
        try testing.expectEqualStrings(c[1], f.encoding.?);
        try testing.expectEqualStrings(encoded_text, f.text.?);
    }
    // What is not in the encoding asked for is shown so, for the person to pick another.
    for ([_][]const u8{ "EUC-JP", "UTF-8" }) |encoding| {
        const text = (try read(&env, "sjis.csv", encoding)).text.?;
        try testing.expect(std.mem.find(u8, text, replacement) != null and std.mem.findScalar(u8, text, ',') != null);
    }
    try testing.expectEqual(@as(?bool, true), (try read(&env, "utf16.csv", "auto")).binary);
}

test "an encoding not known is refused with why" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    try env.file("a.txt", "hi");
    for ([_][]const u8{ "", "latin1", "UTF-7", "shift_jis" }) |encoding| {
        var why: Problem = .{};
        const want = try std.fmt.allocPrint(a, "この文字コードでは読めません：{s}", .{encoding});
        try expectProblem(want, readFileAt(a, env.io, env.root, "a.txt", encoding, &why), &why);
    }
}

fn expectBinary(f: p.FileContent) !void {
    try testing.expectEqual(@as(?bool, true), f.binary);
    try testing.expectEqual(@as(?[]const u8, null), f.text);
}

test "an image an archive and a program are binary in any encoding" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const files_ = [_][2][]const u8{
        .{ "png", "\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01" },
        .{ "zip", "PK\x03\x04\x14\x00\x00\x00\x08\x00\x93\xfa\x96\x7b" },
        .{ "elf", "\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00" },
        .{ "mach-o", "\xcf\xfa\xed\xfe\x07\x00\x00\x01\x03\x00\x00\x00" },
        .{ "exe", "MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00" },
        // In neither UTF-16 has it a U+0000.
        .{ "gz", "\x1f\x8b\x08\x00\xb5\x5d\x8d\x66\x00\x03\xd8\xd8\x41\x41" },
    };
    try folder(&env, &files_);
    for (files_) |f| {
        const known = try read(&env, f[0], null);
        try expectBinary(known);
        for ([_][]const u8{ "auto", "UTF-8", "Shift_JIS", "EUC-JP", "UTF-16LE", "UTF-16BE" }) |encoding| {
            const got = try read(&env, f[0], encoding);
            try expectBinary(got);
            try testing.expectEqualDeep(known, got);
        }
    }
    // One known to be an image by its name is still given as one.
    try env.file("p.png", "\x89PNG");
    const f = try read(&env, "p.png", "Shift_JIS");
    try testing.expectEqual(@as(?[]const u8, null), f.text);
    try testing.expectEqual(@as(?[]const u8, null), f.encoding);
    try testing.expectEqualStrings("iVBORw==", f.image.?.data);
}

fn noBom(text: []const u8) []const u8 {
    var s = text;
    while (std.mem.startsWith(u8, s, "\u{feff}")) s = s[3..];
    return s;
}

test "a text with control characters is read in the encoding picked for it" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    // The BEL and the BS of a log, which a UTF-8 text may hold too.
    const log = "\x07警告\x08\r\n";
    for ([_][]const u8{ "Shift_JIS", "EUC-JP", "UTF-16LE", "UTF-16BE" }) |encoding| {
        try env.file("a.log", try encoded(a, log, encoding));
        try testing.expectEqualStrings(log, noBom((try read(&env, "a.log", encoding)).text.?));
        // Only a byte order mark tells such a text from a binary file.
        const f = try read(&env, "a.log", "auto");
        try testing.expectEqual(std.mem.startsWith(u8, encoding, "UTF-16"), f.text != null);
    }
    // Cut within a character, too, a short one and a long one.
    for ([_][]const u8{ "Shift_JIS", "EUC-JP", "UTF-16LE", "UTF-16BE" }) |encoding| {
        for ([_]usize{ 1, 100 }) |times| {
            var logged: std.ArrayList(u8) = .empty;
            for (0..times) |_| try logged.appendSlice(a, log);
            const whole = try encoded(a, try std.mem.concat(a, u8, &.{ logged.items, "警" }), encoding);
            try env.file("a.log", whole[0 .. whole.len - 1]);
            const got = noBom((try read(&env, "a.log", encoding)).text.?);
            try testing.expectEqualStrings(try std.mem.concat(a, u8, &.{ logged.items, replacement }), got);
        }
    }
    // A binary file without a NUL has them among bytes that are not in the encoding.
    try env.file("a.gpg", "\x85\x02\x0c\x03\xff\x91\x07");
    for ([_][]const u8{ "UTF-8", "Shift_JIS", "EUC-JP" }) |encoding| try expectBinary(try read(&env, "a.gpg", encoding));
}

// Such a text can be right in Shift_JIS as well, in which it is garbage.
test "a utf 8 text cut within a character is not told to be in another encoding" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    const cuts = [_][3][]const u8{
        .{ "2024/01/02 10:00 起動しました\n", "", "\xe8\xb5" },
        .{ "2024/01/02 10:00 起動しました\n", "\xb7", "" },
        .{ "temp 25°C ± 1\n", "", "\xc2" },
        .{ "temp 25°C ± 1\n", "\xb0", "" },
    };
    for (cuts) |c| {
        var log: std.ArrayList(u8) = .empty;
        for (0..30) |_| try log.appendSlice(a, c[0]);
        try env.file("a.log", try std.mem.concat(a, u8, &.{ c[1], log.items, c[2] }));
        try expectBinary(try read(&env, "a.log", "auto"));
        const f = try read(&env, "a.log", "UTF-8");
        try testing.expect(std.mem.find(u8, f.text.?, log.items) != null and !f.writable);
    }
}

test "a file that is not utf 8 is not written" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    const sjis = try encoded(a, encoded_text, "Shift_JIS");
    const utf_16 = try encoded(a, encoded_text, "UTF-16LE");
    // UTF-8 as far as a file too large to be shown is looked at, which ends within a character.
    var large: std.ArrayList(u8) = .empty;
    for (0..max_text_bytes / 2) |_| try large.appendSlice(a, "あ");
    try folder(&env, &.{ .{ "sjis.csv", sjis }, .{ "utf16.csv", utf_16 }, .{ "bin", "a\x00b" }, .{ "large.txt", large.items } });
    for ([_][2][]const u8{ .{ "sjis.csv", sjis }, .{ "utf16.csv", utf_16 }, .{ "bin", "a\x00b" } }) |c| {
        for ([_]?[]const u8{ null, try sha256(a, c[1]) }) |hash| {
            var why: Problem = .{};
            const want = try std.fmt.allocPrint(a, "UTF-8 のテキストではないので、保存できません：{s}", .{c[0]});
            try expectProblem(want, writeFileAt(a, env.io, env.root, c[0], "x", hash, false, &why), &why);
            try testing.expect(!why.conflict);
        }
        try testing.expectEqualStrings(c[1], try env.read(c[0]));
    }
    for ([_][]const u8{ "auto", "Shift_JIS", "UTF-8" }) |encoding| {
        const f = try read(&env, "sjis.csv", encoding);
        try testing.expect(f.text != null and !f.writable);
    }
    var why: Problem = .{};
    _ = try writeFileAt(a, env.io, env.root, "large.txt", "x", null, false, &why);
    // A UTF-8 text read in another encoding is not to be saved as it was read.
    try env.file("utf8.txt", encoded_text);
    try testing.expect(!(try read(&env, "utf8.txt", "Shift_JIS")).writable);
}

test "a utf 8 text is told as before with the name of its encoding when asked" {
    var env = try t.Env.init("gasho-files-");
    defer env.deinit();
    const a = env.arena.allocator();
    try folder(&env, &.{ .{ "a.txt", encoded_text }, .{ "bom.txt", "\xef\xbb\xbfhi" }, .{ "empty.txt", "" }, .{ "sjis.txt", try encoded(a, encoded_text, "Shift_JIS") } });
    for ([_][]const u8{ "a.txt", "bom.txt", "empty.txt" }) |name| {
        const known = try read(&env, name, null);
        try testing.expect(known.text != null and known.writable);
        try testing.expectEqual(@as(?[]const u8, null), known.encoding);
        for ([_][]const u8{ "auto", "UTF-8" }) |encoding| {
            var f = try read(&env, name, encoding);
            try testing.expectEqualStrings("UTF-8", f.encoding.?);
            f.encoding = null;
            try testing.expectEqualDeep(known, f);
        }
    }
    // An app that does not ask for encodings is told what it was told before.
    const f = try read(&env, "sjis.txt", null);
    try testing.expectEqual(@as(?[]const u8, null), f.text);
    try testing.expectEqual(@as(?[]const u8, null), f.encoding);
    try testing.expectEqual(@as(?bool, true), f.binary);
    try testing.expect(f.writable);
}

test "a time past what fits is the largest" {
    try testing.expectEqual(@as(i64, std.math.maxInt(i64)), mtimeMs(.{ .nanoseconds = @as(i96, std.math.maxInt(i64)) * std.time.ns_per_s }));
    try testing.expectEqual(@as(i64, -1), mtimeMs(.{ .nanoseconds = -1_500_000 }));
}
