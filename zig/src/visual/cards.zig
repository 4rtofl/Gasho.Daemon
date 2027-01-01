// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The G2RUSL texts a session's agent passed through g2_check, and the cards of its replies (g2/cards.rs): a reply
//! places a text by its ticket (`[g2:6tqf2d]`, a line of its own), and the app is sent the text with it. The texts
//! come from the session's record alone, where the calls of g2_check are with what they were given.

const std = @import("std");
const Allocator = std.mem.Allocator;
const Io = std.Io;
const p = @import("../proto/protocol.zig");
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const screen = @import("screen.zig");
const tickets_of = @import("ticket.zig");
const check = @import("check.zig");

/// The texts kept of a session: the latest ones.
const MAX_TEXTS = 200;
const MAX_KEPT = 4 * 1024 * 1024;
/// The calls of g2_check not answered yet that are remembered.
const MAX_CALLS = 50;
/// The cards of one text of a reply.
const MAX_PLACED = 4;
/// The bytes of cards sent at once (a page, or what was appended).
const MAX_SENT = 4 * 1024 * 1024;

/// The names of its tool on Gasho's MCP server.
pub const CHECK = "g2_check";

/// Whether a tool, by its name in a record of Claude Code's form, is Gasho's g2_check.
pub fn isCheck(name: []const u8) bool {
    return std.mem.eql(u8, name, "mcp__gasho__" ++ CHECK);
}

/// The texts of a session, by their tickets. It owns its strings (`gpa` is the same for every call).
pub const Cards = struct {
    /// The latest last.
    texts: std.array_hash_map.String([]const u8) = .empty,
    /// The calls of g2_check not answered yet: what each was given, once it is known.
    calls: std.array_hash_map.String(?[]const u8) = .empty,

    pub fn deinit(c: *Cards, gpa: Allocator) void {
        for (c.texts.keys(), c.texts.values()) |k, v| {
            gpa.free(k);
            gpa.free(v);
        }
        c.texts.deinit(gpa);
        for (c.calls.keys(), c.calls.values()) |k, v| {
            gpa.free(k);
            if (v) |s| gpa.free(s);
        }
        c.calls.deinit(gpa);
        c.* = .{};
    }

    pub fn isEmpty(c: *const Cards) bool {
        return c.texts.count() == 0 and c.calls.count() == 0;
    }

    /// g2_check was called (`id`) with `input`; an agent may tell the call before its input.
    pub fn called(c: *Cards, gpa: Allocator, id: []const u8, input: ?json.Value) Allocator.Error!void {
        const source = if (input) |i| json.Value.asString(i.get("source")) else null;
        const found = c.calls.getIndex(id);
        const index = found orelse blk: {
            const key = try gpa.dupe(u8, id);
            errdefer gpa.free(key);
            try c.calls.put(gpa, key, null);
            break :blk c.calls.count() - 1;
        };
        if (source) |s| {
            if (s.len <= tickets_of.MAX_SOURCE) {
                const known = &c.calls.values()[index];
                const new = try gpa.dupe(u8, s);
                if (known.*) |old| gpa.free(old);
                known.* = new;
            }
        }
        if (c.calls.count() > MAX_CALLS) {
            const key = c.calls.keys()[0];
            const value = c.calls.values()[0];
            c.calls.orderedRemoveAt(0);
            gpa.free(key);
            if (value) |v| gpa.free(v);
        }
    }

    /// A tool's call ended: the text of one of g2_check that did not fail is the session's.
    pub fn answered(c: *Cards, gpa: Allocator, id: []const u8, is_error: bool) Allocator.Error!void {
        const kv = c.calls.fetchOrderedRemove(id) orelse return;
        gpa.free(kv.key);
        const source = kv.value orelse return;
        defer gpa.free(source);
        if (!is_error) try c.add(gpa, source);
    }

    /// Takes the text of a call that has ended (copied).
    pub fn add(c: *Cards, gpa: Allocator, source: []const u8) Allocator.Error!void {
        if (source.len > tickets_of.MAX_SOURCE) return;
        const ticket = tickets_of.ticket(source);
        const owned = try gpa.dupe(u8, source);
        errdefer gpa.free(owned);
        const key = try gpa.dupe(u8, &ticket);
        errdefer gpa.free(key);
        try c.texts.ensureUnusedCapacity(gpa, 1);
        if (c.texts.fetchOrderedRemove(&ticket)) |old| {
            gpa.free(old.key);
            gpa.free(old.value);
        }
        c.texts.putAssumeCapacity(key, owned);
        c.trim(gpa);
    }

    /// Takes the texts of an older part of the session's record: those known already stay the later ones. `older` is
    /// used up.
    pub fn addOlder(c: *Cards, gpa: Allocator, older: *Cards) Allocator.Error!void {
        var newer = c.texts;
        c.texts = older.texts;
        older.texts = .empty;
        older.deinit(gpa);
        try c.texts.ensureUnusedCapacity(gpa, newer.count());
        for (newer.keys(), newer.values()) |k, v| {
            if (c.texts.fetchOrderedRemove(k)) |old| {
                gpa.free(old.key);
                gpa.free(old.value);
            }
            c.texts.putAssumeCapacity(k, v);
        }
        newer.deinit(gpa);
        c.trim(gpa);
    }

    /// Leaves out the oldest past what is kept.
    fn trim(c: *Cards, gpa: Allocator) void {
        var bytes: usize = 0;
        for (c.texts.values()) |v| bytes += v.len;
        while (c.texts.count() > MAX_TEXTS or bytes > MAX_KEPT) {
            if (c.texts.count() == 0) break;
            const key = c.texts.keys()[0];
            const value = c.texts.values()[0];
            c.texts.orderedRemoveAt(0);
            bytes -= value.len;
            gpa.free(key);
            gpa.free(value);
        }
    }

    /// The texts that `entries` place (copied into `arena`). Nothing is checked here: a session's manager asks this
    /// with its lock held, and attaches them (`Placed.attach`) without it.
    pub fn placed(c: *const Cards, arena: Allocator, entries: []const p.TranscriptEntry) Allocator.Error!Placed {
        var out: Placed = .{};
        if (c.texts.count() == 0) return out;
        for (entries) |e| {
            if (!isTheAgents(e)) continue;
            for (e.blocks) |b| {
                if (b != .text) continue;
                for (try tickets(arena, b.text.text)) |ticket| {
                    const source = c.texts.get(ticket) orelse continue;
                    const slot = try out.texts.getOrPut(arena, try arena.dupe(u8, ticket));
                    if (!slot.found_existing) slot.value_ptr.* = try arena.dupe(u8, source);
                }
            }
        }
        return out;
    }

    /// Puts the cards of the agent's texts into `entries`, about to be sent. The entries' new parts are in `arena`.
    pub fn attach(c: *const Cards, arena: Allocator, entries: []p.TranscriptEntry) Allocator.Error!void {
        var placed_texts = try c.placed(arena, entries);
        try placed_texts.attach(arena, entries);
    }

    /// As serde writes it: the empty maps are left out.
    pub fn toJson(c: *const Cards, arena: Allocator) Allocator.Error!json.Value {
        var out: json.Value = json.empty_object;
        if (c.texts.count() != 0) {
            var o: json.Object = .empty;
            for (c.texts.keys(), c.texts.values()) |k, v| try o.put(arena, k, .{ .string = v });
            try json.put(arena, &out, "texts", .{ .object = o });
        }
        if (c.calls.count() != 0) {
            var o: json.Object = .empty;
            for (c.calls.keys(), c.calls.values()) |k, v| try o.put(arena, k, if (v) |s| .{ .string = s } else .null);
            try json.put(arena, &out, "calls", .{ .object = o });
        }
        return out;
    }

    /// As serde reads it (a missing map is empty); `error.Invalid` for another shape.
    pub fn fromJson(gpa: Allocator, v: json.Value) (Allocator.Error || error{Invalid})!Cards {
        var c: Cards = .{};
        errdefer c.deinit(gpa);
        if (v != .object) return error.Invalid;
        if (v.get("texts")) |t| {
            if (t != .object) return error.Invalid;
            for (t.object.keys(), t.object.values()) |k, value| {
                if (value != .string) return error.Invalid;
                try c.texts.ensureUnusedCapacity(gpa, 1);
                const key = try gpa.dupe(u8, k);
                errdefer gpa.free(key);
                c.texts.putAssumeCapacity(key, try gpa.dupe(u8, value.string));
            }
        }
        if (v.get("calls")) |t| {
            if (t != .object) return error.Invalid;
            for (t.object.keys(), t.object.values()) |k, value| {
                if (value != .string and value != .null) return error.Invalid;
                try c.calls.ensureUnusedCapacity(gpa, 1);
                const key = try gpa.dupe(u8, k);
                errdefer gpa.free(key);
                c.calls.putAssumeCapacity(key, if (value == .string) try gpa.dupe(u8, value.string) else null);
            }
        }
        return c;
    }
};

/// Whether an entry is the agent's own words: only those have cards.
fn isTheAgents(e: p.TranscriptEntry) bool {
    return e.role == .assistant and e.is_sidechain != true;
}

/// The texts that some entries place, taken out of their session (`Cards.placed`), by their tickets.
pub const Placed = struct {
    texts: std.array_hash_map.String([]const u8) = .empty,

    /// The card of a ticket, its text checked again; none for a ticket the session has no text of.
    fn card(pl: *const Placed, arena: Allocator, ticket: []const u8) Allocator.Error!?p.ReplyCard {
        const source = pl.texts.get(ticket) orelse return null;
        const words = try check.words(arena, source) orelse return null;
        return .{ .ticket = ticket, .source = source, .words = words };
    }

    /// Puts the cards into the entries they were looked for in. Past MAX_SENT, the older go without.
    pub fn attach(pl: *const Placed, arena: Allocator, entries: []p.TranscriptEntry) Allocator.Error!void {
        if (pl.texts.count() == 0) return;
        var left: usize = MAX_SENT;
        var i = entries.len;
        while (i > 0) {
            i -= 1;
            const e = &entries[i];
            if (!isTheAgents(e.*)) continue;
            const blocks = try arena.dupe(p.TranscriptBlock, e.blocks);
            for (blocks) |*b| {
                if (b.* != .text) continue;
                var found: std.ArrayList(p.ReplyCard) = .empty;
                for (try tickets(arena, b.text.text)) |ticket| {
                    if (found.items.len == MAX_PLACED) break;
                    const one = try pl.card(arena, try arena.dupe(u8, ticket)) orelse continue;
                    const size = one.source.len + one.words.len;
                    if (size > left) {
                        left = 0;
                        break;
                    }
                    left -= size;
                    try found.append(arena, one);
                }
                b.text.cards = if (found.items.len != 0) found.items else null;
            }
            e.blocks = blocks;
        }
    }
};

/// The order in which what is appended to a session is sent. Its cards are checked without the lock of the session's
/// manager, and its tasks append side by side: a place is taken with that lock held, so that what was appended after a
/// text still being checked waits for it. It must stay where it is while a place is held.
pub const Order = struct {
    places: u64 = 0,
    /// The place whose turn it is.
    now: u64 = 0,
    mutex: Io.Mutex = .init,
    moved: Io.Condition = .init,

    /// With the manager's lock held.
    pub fn place(o: *Order) InOrder {
        const at = o.places;
        o.places += 1;
        return .{ .at = at, .order = o };
    }
};

/// A place in an `Order`, kept until what has it is sent: `release` it then, and the next one's turn comes.
pub const InOrder = struct {
    at: u64,
    order: *Order,

    /// Waits until all before it have been sent. Not to be asked with the manager's lock held: they take it.
    pub fn wait(self: InOrder, io: Io) void {
        const o = self.order;
        o.mutex.lockUncancelable(io);
        defer o.mutex.unlock(io);
        while (o.now < self.at) o.moved.waitUncancelable(io, &o.mutex);
    }

    pub fn release(self: InOrder, io: Io) void {
        self.wait(io);
        const o = self.order;
        o.mutex.lockUncancelable(io);
        o.now = self.at + 1;
        o.mutex.unlock(io);
        o.moved.broadcast(io);
    }
};

/// The tickets a text places, each once, in order: `[g2:6tqf2d]` alone on its line, outside fenced code. The slices
/// are of `text`.
pub fn tickets(arena: Allocator, text: []const u8) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    if (std.mem.find(u8, text, "[g2:") == null) return out.items;
    var seen: std.array_hash_map.String(void) = .empty;
    // The fence that is open: its mark, and how long it is.
    var fence: ?struct { u8, usize } = null;
    var lines = std.mem.splitScalar(u8, text, '\n');
    while (lines.next()) |raw| {
        const line = screen.trimWhite(raw);
        const mark: ?u8 = if (line.len > 0 and (line[0] == '`' or line[0] == '~')) line[0] else null;
        var long: usize = 0;
        if (mark) |m| {
            while (long < line.len and line[long] == m) long += 1;
        }
        if (fence) |f| {
            if (mark != null and mark.? == f[0] and long >= f[1] and line.len == long) fence = null;
            continue;
        }
        if (mark) |m| {
            // A line of backticks closed in itself (```foo```) is code in a sentence, as CommonMark has it.
            if (long >= 3 and !(m == '`' and std.mem.findScalar(u8, line[long..], '`') != null)) {
                fence = .{ m, long };
                continue;
            }
        }
        if (!std.mem.startsWith(u8, line, "[g2:") or !std.mem.endsWith(u8, line, "]")) continue;
        const t = line[4 .. line.len - 1];
        if (t.len != tickets_of.LENGTH) continue;
        const valid = for (t) |c| {
            if (!std.ascii.isDigit(c) and !std.ascii.isLower(c)) break false;
        } else true;
        if (!valid) continue;
        const slot = try seen.getOrPut(arena, t);
        if (!slot.found_existing) try out.append(arena, t);
    }
    return out.items;
}
