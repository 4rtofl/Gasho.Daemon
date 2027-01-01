// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The models as Claude Code's /model picker names them on this machine (models.rs; models.json in the state folder, in
//! the form the TypeScript gasho-daemon writes): read from a picker on screen, and, when they are unknown or a day old,
//! by opening one idle session's picker and closing it again (Esc) without changing anything.
//!
//! `Names` holds what was read and what is waited for (it locks itself). The looks at a picker need what
//! switching.Host has, and `Probes`: the status of a session right now, and the guard that keeps others from typing
//! into its terminal meanwhile (launch.rs's `flushing`).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const js = @import("../base/js.zig");
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const fs = @import("../base/fs.zig");
const clone = @import("../base/clone.zig").clone;
const Why = @import("../base/why.zig").Why;
const log = @import("../base/log.zig").log;
const p = @import("../proto/protocol.zig");
const machine = @import("../core/machine.zig");
const sc = @import("../visual/screen.zig");
const regex = @import("../visual/regex.zig");
const dialogs = @import("dialogs.zig");
const model_catalog = @import("model_catalog.zig");
const terminal_mod = @import("terminal.zig");
const switching = @import("switching.zig");

const Screen = sc.Screen;
pub const Models = machine.Models;

/// How long the model names read from the /model picker are trusted before an idle session is asked again.
const MODELS_MAX_AGE_MS: i64 = 24 * 3_600_000;
/// At most one look at the /model picker just to read the model names, per this interval.
const MODELS_PROBE_INTERVAL_MS: i64 = 10 * 60_000;
/// A session is used to read the model names only once it has run this long (Claude Code has finished starting).
const PROBE_MIN_AGE_MS: i64 = 30_000;
/// After a look at the model names whose "/model" was not taken in time, how long to watch for the picker it opens.
const LATE_PICKER_WATCH_MS: i64 = 5 * 60_000;
/// How long to watch for a /model picker that Claude Code may still open (see closeLatePicker).
const LATE_PICKER_WAIT_MS: i64 = 10_000;

/// The models of the /model picker by Claude Code's names: "Opus 5.5", and for "default" the model it stands for
/// ("Sonnet 5.5"), read from the start of its description.
pub fn pickerCatalog(arena: Allocator, options: []const sc.PickerOption) Allocator.Error![]const p.ModelOption {
    var out: std.ArrayList(p.ModelOption) = .empty;
    for (model_catalog.ALIASES) |a| {
        const o = for (options) |x| {
            if (dialogs.pickerMatches(x.label, a)) break x;
        } else continue;
        var name = o.label;
        if (std.mem.eql(u8, a, "default")) {
            name = "";
            if (o.detail) |d| {
                var it = std.mem.splitSequence(u8, d, "·");
                name = js.trim(it.first());
            }
        }
        try out.append(arena, .{ .id = a, .name = if (name.len == 0) o.label else name });
    }
    return out.items;
}

/// The name the account's list of Claude Code's models (`catalog`) gives a model, when it has it.
fn catalogName(catalog: ?[]const p.CatalogModel, model: p.SessionModel) ?[]const u8 {
    for (catalog orelse return null) |m| {
        if (std.mem.eql(u8, m.value, model)) return m.display_name;
    }
    return null;
}

fn pickerName(models: ?Models, model: p.SessionModel) ?[]const u8 {
    for ((models orelse return null).options) |o| {
        if (std.mem.eql(u8, o.id, model)) return o.name;
    }
    return null;
}

/// The name of a model for messages: the picker's name with its version when known ("Opus 5.5"; modelName in
/// daemon.ts), else the account's list's. Another of Claude Code's models (4rtofl/Gasho.Epic#1159) by the list's name
/// ("Mythos 5.2"), else by its value.
pub fn modelName(models: ?Models, catalog: ?[]const p.CatalogModel, model: p.SessionModel) []const u8 {
    const word = model_catalog.alias(model) orelse return catalogName(catalog, model) orelse model;
    if (std.mem.eql(u8, word, "default")) return "既定のモデル";
    const kind: []const u8 = if (std.mem.eql(u8, word, "opus"))
        "Opus"
    else if (std.mem.eql(u8, word, "fable"))
        "Fable"
    else if (std.mem.eql(u8, word, "sonnet"))
        "Sonnet"
    else
        "Haiku";
    return pickerName(models, model) orelse catalogName(catalog, model) orelse kind;
}

/// Whether the session already uses the model asked for: its name ("Opus 5.5") is the one the picker gives for that
/// model, else the account's list (for another of Claude Code's models, only the list). A session on another version
/// ("Opus 4.6") is switched. "default" always switches: the session's name does not say whether it follows the default
/// (sameModel in daemon.ts).
pub fn sameModel(
    arena: Allocator,
    models: ?Models,
    catalog: ?[]const p.CatalogModel,
    current: ?[]const u8,
    model: p.SessionModel,
) Allocator.Error!bool {
    var now = current orelse return false;
    if (now.len == 0 or std.mem.eql(u8, model, "default")) return false;
    const picker = if (model_catalog.alias(model) != null) pickerName(models, model) else null;
    const name = picker orelse catalogName(catalog, model) orelse return false;
    if (regex.of("(?i)\\s*\\(default\\)\\s*$").match(now)) |m| now = now[0..m.start()];
    return std.mem.eql(u8, try std.ascii.allocLowerString(arena, name), try std.ascii.allocLowerString(arena, now));
}

/// What a look at the model names came to.
pub const Probe = enum {
    read,
    not_read,
    /// Claude Code did not take the Enter of "/model" in time, and may still open the picker.
    unsure,
};

/// What the looks at a picker need beside switching.Host.
pub const Probes = struct {
    ctx: *anyopaque,
    vtable: *const VTable,

    pub const VTable = struct {
        /// The session's status right now (launch.rs's current_status of its Claude Code's PID).
        currentStatus: *const fn (*anyopaque, i64) Io.Cancelable!?p.SessionStatus,
        /// Takes the terminal for typing; false when someone else has it.
        takeTerminal: *const fn (*anyopaque, []const u8) bool,
        releaseTerminal: *const fn (*anyopaque, []const u8) void,
    };
};

/// A managed session, as probeWhenStale chooses among them.
pub const Candidate = struct {
    session_id: []const u8,
    terminal: []const u8,
    pid: i64,
    name: []const u8,
    launched_at: i64,
    hibernated: bool = false,
    /// Its tracked status is idle.
    idle: bool,
    /// Inputs that wait to be typed.
    pending: usize = 0,
    /// Someone types into its terminal now.
    flushing: bool = false,
    /// Its terminal did not answer this refresh.
    unanswered: bool = false,
    /// It runs with an API connection.
    api: bool = false,
};

/// Of the candidates that can take a look (running a while, idle, nothing waiting), the newest: its conversation is the
/// shortest, so the /model note disturbs the least, and its Claude Code has finished starting.
pub fn probeCandidate(now: i64, all: []const Candidate) ?Candidate {
    var best: ?Candidate = null;
    for (all) |m| {
        if (m.hibernated or now -% m.launched_at <= PROBE_MIN_AGE_MS or !m.idle or m.pending != 0 or m.flushing or
            m.unanswered or m.api) continue;
        if (best == null or m.launched_at > best.?.launched_at) best = m;
    }
    return best;
}

pub const Names = struct {
    gpa: Allocator,
    mutex: Io.Mutex = .init,
    /// What was read last, in its own arena.
    models: ?Models = null,
    arena: std.heap.ArenaAllocator.State = .init,
    /// Sessions where a /model picker may still open from a look, and until when it is watched for.
    late_picker: std.array_hash_map.String(i64) = .empty,
    next_probe: i64 = 0,

    pub fn init(gpa: Allocator) Names {
        return .{ .gpa = gpa };
    }

    pub fn deinit(n: *Names) void {
        var a = n.arena.promote(n.gpa);
        a.deinit();
        for (n.late_picker.keys()) |k| n.gpa.free(k);
        n.late_picker.deinit(n.gpa);
    }

    /// Takes over the names read (from models.json at the start, or a picker). The lock is held.
    fn keep(n: *Names, models: Models) Allocator.Error!void {
        var next: std.heap.ArenaAllocator = .init(n.gpa);
        errdefer next.deinit();
        const copy = try clone(next.allocator(), models);
        var old = n.arena.promote(n.gpa);
        old.deinit();
        n.arena = next.state;
        n.models = copy;
    }

    /// The names at the start (machine.readModels).
    pub fn set(n: *Names, io: Io, models: Models) Allocator.Error!void {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        try n.keep(models);
    }

    /// A copy in `arena`.
    pub fn current(n: *Names, io: Io, arena: Allocator) Allocator.Error!?Models {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        return try clone(arena, n.models);
    }

    /// Keeps the model names read from a /model picker on screen, and writes models.json. A list with fewer models than a
    /// recent one is not taken (part of the picker may have been cut off). Returns whether the names were taken: then
    /// the caller sends the capabilities again.
    pub fn remember(
        n: *Names,
        io: Io,
        arena: Allocator,
        state_dir: []const u8,
        screen: []const u8,
        now: i64,
    ) (Allocator.Error || Io.Cancelable)!bool {
        const options = try pickerCatalog(arena, try sc.modelPickerOptions(arena, screen));
        if (options.len == 0) return false;
        const models: Models = .{ .at = now, .options = options };
        {
            try n.mutex.lock(io);
            defer n.mutex.unlock(io);
            if (n.models) |kept| {
                if (now - kept.at < MODELS_MAX_AGE_MS and options.len < kept.options.len) return false;
            }
            try n.keep(models);
        }
        const value = try json.from(arena, .{ .at = models.at, .options = models.options });
        const text = try std.fmt.allocPrint(arena, "{s}\n", .{try json.stringifyAlloc(arena, value)});
        const file = try std.fs.path.join(arena, &.{ state_dir, "models.json" });
        fs.writePrivate(io, file, text) catch |e| switch (e) {
            error.Canceled => return error.Canceled,
            else => {},
        };
        return true;
    }

    fn setNextProbe(n: *Names, io: Io, at: i64) void {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        n.next_probe = at;
    }

    fn watchLatePicker(n: *Names, io: Io, session_id: []const u8, until: i64) Allocator.Error!void {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        const g = try n.late_picker.getOrPut(n.gpa, session_id);
        if (!g.found_existing) g.key_ptr.* = n.gpa.dupe(u8, session_id) catch |e| {
            _ = n.late_picker.orderedRemove(session_id);
            return e;
        };
        g.value_ptr.* = until;
    }

    pub fn latePickerUntil(n: *Names, io: Io, session_id: []const u8) ?i64 {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        return n.late_picker.get(session_id);
    }

    pub fn forgetLatePicker(n: *Names, io: Io, session_id: []const u8) void {
        n.mutex.lockUncancelable(io);
        defer n.mutex.unlock(io);
        if (n.late_picker.fetchOrderedRemove(session_id)) |kv| n.gpa.free(kv.key);
    }

    /// The session went on under another id (/clear).
    pub fn moveLatePicker(n: *Names, io: Io, from: []const u8, to: []const u8) Allocator.Error!void {
        const until = n.latePickerUntil(io, from) orelse return;
        try n.watchLatePicker(io, to, until);
        n.forgetLatePicker(io, from);
    }

    /// Closes a /model picker that a look at the model names opened late (see probeIn), while it is watched for. A
    /// picker opened by someone at the session's terminal is left alone after that.
    pub fn closeProbePicker(
        n: *Names,
        h: *const switching.Host,
        probes: Probes,
        arena: Allocator,
        session_id: []const u8,
        terminal: []const u8,
        screen: []const u8,
        now: i64,
    ) (Allocator.Error || Io.Cancelable)!void {
        const until = n.latePickerUntil(h.io, session_id) orelse return;
        if (now > until) return n.forgetLatePicker(h.io, session_id);
        if ((try sc.modelPickerOptions(arena, screen)).len == 0 and try sc.switchQuestion(arena, screen) == null) return;
        n.forgetLatePicker(h.io, session_id);
        if (!probes.vtable.takeTerminal(probes.ctx, terminal)) return;
        defer probes.vtable.releaseTerminal(probes.ctx, terminal);
        var why: Why = .{};
        switching.closePicker(h, arena, terminal, &why) catch |e| switch (e) {
            error.Failed => log("could not close the /model picker in {s} {s}", .{ terminal, why.text }),
            else => |x| return x,
        };
    }

    /// When the model names are unknown or old, the /model picker of one of the candidates is opened and closed again to
    /// read them. Not one whose terminal did not answer this refresh: the reads before typing wait for it far longer, and
    /// the refresh with them.
    pub fn probeWhenStale(
        n: *Names,
        h: *const switching.Host,
        probes: Probes,
        arena: Allocator,
        candidates: []const Candidate,
        now: i64,
    ) (Allocator.Error || Io.Cancelable)!void {
        {
            try n.mutex.lock(h.io);
            defer n.mutex.unlock(h.io);
            const stale = n.models == null or now - n.models.?.at > MODELS_MAX_AGE_MS;
            if (!stale or now < n.next_probe) return;
        }
        const c = probeCandidate(now, candidates) orelse return;
        try n.probeIn(h, probes, arena, c);
    }

    /// Reads the model names in a session's /model picker (opened and closed again); nothing else types meanwhile. Not
    /// while someone is typing in the session's terminal (their text would be erased). After a failure, the next try
    /// waits as long as the names are trusted: a picker that could not be read once is likely to stay so.
    fn probeIn(n: *Names, h: *const switching.Host, probes: Probes, arena: Allocator, c: Candidate) (Allocator.Error || Io.Cancelable)!void {
        if (!probes.vtable.takeTerminal(probes.ctx, c.terminal)) return;
        defer probes.vtable.releaseTerminal(probes.ctx, c.terminal);
        n.setNextProbe(h.io, util.nowMs() + MODELS_PROBE_INTERVAL_MS);
        var why: Why = .{};
        const probe: ?Probe = probe: {
            const status = try probes.vtable.currentStatus(probes.ctx, c.pid);
            if (status == null or status.? != .idle) break :probe .read;
            const s = h.terminals.screen(arena, c.terminal, &why) catch |e| switch (e) {
                error.Failed => break :probe null,
                else => |x| return x,
            };
            const typed = try sc.typedInBox(arena, s);
            if (typed == null or typed.?.len != 0) break :probe .read;
            break :probe probeModels(h, arena, c.terminal, &why) catch |e| switch (e) {
                error.Failed => null,
                else => |x| return x,
            };
        };
        if (probe) |result| {
            if (result == .read) return;
            n.setNextProbe(h.io, util.nowMs() + MODELS_MAX_AGE_MS);
            log("could not read the model names in {s}; trying again in a day", .{c.name});
            // The picker may open later still; it is closed when it does (see closeProbePicker).
            if (result == .unsure) try n.watchLatePicker(h.io, c.session_id, util.nowMs() + LATE_PICKER_WATCH_MS);
        } else {
            n.setNextProbe(h.io, util.nowMs() + MODELS_MAX_AGE_MS);
            log("could not read the model names in {s} {s}", .{ c.name, why.text });
        }
    }
};

const PickerShown = struct {
    pub fn check(_: PickerShown, a: Allocator, s: Screen) Allocator.Error!bool {
        return (try sc.modelPickerOptions(a, s.plain)).len > 0;
    }
};

const PickerOrQuestion = struct {
    pub fn check(_: PickerOrQuestion, a: Allocator, s: Screen) Allocator.Error!bool {
        return (try sc.modelPickerOptions(a, s.plain)).len > 0 or try sc.switchQuestion(a, s.plain) != null;
    }
};

/// Opens the /model picker only to read the model names, and closes it again without changing anything (Esc).
fn probeModels(h: *const switching.Host, arena: Allocator, terminal: []const u8, why: *Why) terminal_mod.Error!Probe {
    switch (try h.vtable.typeInput(h.ctx, arena, terminal, "/model", why)) {
        .not_typed => return .not_read,
        .unsure => {
            try closeLatePicker(h, arena, terminal, why);
            return .unsure;
        },
        .sent => {},
    }
    const opened = try switching.waitScreen(h, arena, terminal, PickerShown{}, 3000, 200);
    var read = false;
    if (opened) |s| {
        read = try h.vtable.rememberModels(h.ctx, arena, s.plain);
    }
    try switching.closePicker(h, arena, terminal, why);
    return if (read) .read else .not_read;
}

/// After "/model" came back unsure from type_input, Claude Code may still open the picker: closed if it does.
pub fn closeLatePicker(h: *const switching.Host, arena: Allocator, terminal: []const u8, why: *Why) terminal_mod.Error!void {
    const opened = try switching.waitScreen(h, arena, terminal, PickerOrQuestion{}, LATE_PICKER_WAIT_MS, 200);
    if (opened != null) try switching.closePicker(h, arena, terminal, why);
}

// ---- tests ----

const testing = std.testing;

fn option(label: []const u8, detail: ?[]const u8) sc.PickerOption {
    return .{ .label = label, .detail = detail, .cursor = false, .current = false };
}

fn expectOptions(want: []const [2][]const u8, got: []const p.ModelOption) !void {
    try testing.expectEqual(want.len, got.len);
    for (want, got) |w, g| {
        try testing.expectEqualStrings(w[0], g.id);
        try testing.expectEqualStrings(w[1], g.name);
    }
}

test "the pickers models are named as claude code names them and default by the model it stands for" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try expectOptions(&.{ .{ "default", "Sonnet 5.5" }, .{ "opus", "Opus 5.5" }, .{ "haiku", "Haiku 5.5" } }, try pickerCatalog(a, &.{
        option("Default (recommended)", "Sonnet 5.5 · Best for everyday tasks"),
        option("Opus 5.5", "Most capable"),
        option("Haiku 5.5", null),
        option("Opus 4.6 (1M context)", null),
    }));
    // Without a description, "default" keeps the picker's label.
    try expectOptions(&.{.{ "default", "Default" }}, try pickerCatalog(a, &.{option("Default", null)}));
    try testing.expectEqual(0, (try pickerCatalog(a, &.{})).len);
    // The other models of an open "More models" are not among the five.
    const fx = @import("../visual/screen_fixtures.zig");
    const got = try pickerCatalog(a, try sc.modelPickerOptions(a, fx.PICKER_OTHERS_2_1_353));
    const ids = [_][]const u8{ "default", "opus", "fable", "sonnet", "haiku" };
    try testing.expectEqual(ids.len, got.len);
    for (ids, got) |id, o| try testing.expectEqualStrings(id, o.id);
}

test "a model is named and compared by the pickers names once they are known" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const models: Models = .{ .at = 1, .options = &.{ .{ .id = "default", .name = "Sonnet 5.5" }, .{ .id = "opus", .name = "Opus 5.5" } } };
    try testing.expectEqualStrings("Opus 5.5", modelName(models, null, "opus"));
    try testing.expectEqualStrings("Haiku", modelName(models, null, "haiku"));
    try testing.expectEqualStrings("Opus", modelName(null, null, "opus"));
    try testing.expectEqualStrings("既定のモデル", modelName(models, null, "default"));
    try testing.expect(try sameModel(a, models, null, "Opus 5.5", "opus"));
    try testing.expect(try sameModel(a, models, null, "opus 5.5 (default)", "opus"));
    try testing.expect(!try sameModel(a, models, null, "Opus 4.6", "opus"));
    try testing.expect(!try sameModel(a, models, null, "Sonnet 5.5", "default"));
    try testing.expect(!try sameModel(a, null, null, "Opus 5.5", "opus"));
    try testing.expect(!try sameModel(a, models, null, null, "opus"));
}

// 4rtofl/Gasho.Epic#1159
test "another of claude codes models is named and compared by the name the accounts list gives it" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const catalog = try model_catalog.catalog_2_1_353(a);
    const mythos = "claude-mythos-5-2";
    try testing.expectEqualStrings("Mythos 5.2", modelName(null, catalog, mythos));
    try testing.expectEqualStrings("Opus 4.8", modelName(null, catalog, "claude-opus-4-8"));
    // Without the list (it could not be read), or one it does not have: its value.
    try testing.expectEqualStrings(mythos, modelName(null, null, mythos));
    try testing.expectEqualStrings("claude-zephyr-9", modelName(null, catalog, "claude-zephyr-9"));
    try testing.expect(try sameModel(a, null, catalog, "Mythos 5.2", mythos));
    try testing.expect(try sameModel(a, null, catalog, "mythos 5.2 (default)", mythos));
    try testing.expect(!try sameModel(a, null, catalog, "Mythos 5.1", mythos));
    try testing.expect(!try sameModel(a, null, null, "Mythos 5.2", mythos));
    // The five by the picker's names, else by the list's ("default" stays the default).
    try testing.expectEqualStrings("Opus 5.5", modelName(null, catalog, "opus"));
    try testing.expect(try sameModel(a, null, catalog, "Opus 5.5", "opus"));
    try testing.expectEqualStrings("既定のモデル", modelName(null, catalog, "default"));
}
