// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a hub part imports from gasho-plugin-host (plugin-host/src/imports.rs): its own state (hub-host), the working
//! servers with their sessions and worktrees (daemons: a call goes to gasho-hub), the values the Gasho server keeps for
//! it (shared), and the apps' redraws (ui-host). No commands and no gh: the world has neither.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const protocol = @import("../../proto/protocol.zig");
const runtime = @import("../wasm/runtime.zig");
const screens = @import("../wasm/screens.zig");
const values = @import("../wasm/values.zig");
const parts = @import("parts.zig");
const say = @import("say.zig").say;

pub const bad_json = "値が JSON ではありません。";
/// What a part may give an import in one call (its arguments together), in bytes, as given and as sent to gasho-hub
/// (JSON). A shared value has less.
pub const given_limit = 4 << 20;
pub const given_too_much = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
/// A shared value, as JSON, in bytes: the Gasho server's limit (maxSharedBytes), and its words.
const shared_limit = 64 << 10;
const shared_too_large = "値が大きすぎます（64KB まで）。";
/// How long a value the Gasho server keeps (plugin.shared.set, plugin.setting.set) is waited for.
const set_wait_ms = 10_000;
/// How long a call of a daemon part (daemons.call) is waited for: longer than the longest method (120 s).
const daemons_wait_ms = 130_000;
/// …and past the time daemons.call-with gives.
const daemons_grace_ms = 1_000;
pub const no_answer = "Gasho サーバーから答えがありません。";

pub const CallOptions = struct {
    summary: ?[]u8 = null,
    timeout_ms: ?u32 = null,

    pub fn deinit(o: CallOptions, gpa: Allocator) void {
        if (o.summary) |s| gpa.free(s);
    }
};

/// The request of an import: answered on the event thread, or from a task of the instance.
pub fn onRequest(ctx: *anyopaque, r: *runtime.Request) void {
    const part: *parts.Part = @ptrCast(@alignCast(ctx));
    if (part.core.handle(r)) return;
    const eql = std.mem.eql;
    if ((eql(u8, r.iface, "gasho:plugin/daemons") and (eql(u8, r.func, "call") or eql(u8, r.func, "call-with"))) or
        (eql(u8, r.iface, "gasho:plugin/hub-host") and eql(u8, r.func, "set-setting")) or
        (eql(u8, r.iface, "gasho:plugin/shared") and eql(u8, r.func, "set")))
    {
        r.inst.group.concurrent(part.io(), waiting, .{ part, r }) catch {
            r.trap("no task for the import");
            r.deinit();
        };
        return;
    }
    defer r.deinit();
    answer(part, r) catch |e| r.trap(@errorName(e));
}

fn userError(a: Allocator, message: []const u8) !json.Value {
    return json.from(a, .{ .err = .{ .tag = "user", .val = message } });
}

fn okValue(a: Allocator, v: json.Value) !json.Value {
    var out = json.empty_object;
    try json.put(a, &out, "ok", v);
    return out;
}

fn answer(part: *parts.Part, r: *runtime.Request) !void {
    const a = r.arena.allocator();
    const eql = std.mem.eql;
    const io = part.io();
    const gpa = part.gpa();
    const f = r.func;
    if (eql(u8, r.iface, "gasho:plugin/hub-host")) {
        if (eql(u8, f, "id")) return r.reply(.{ .string = part.id });
        if (eql(u8, f, "api")) return r.reply(.{ .string = @import("../wasm/api.zig").version });
        if (eql(u8, f, "data-dir")) return r.reply(.{ .string = part.data_dir });
        if (eql(u8, f, "version")) {
            part.mutex.lockUncancelable(io);
            defer part.mutex.unlock(io);
            return r.reply(.{ .string = try a.dupe(u8, part.start.version) });
        }
        if (eql(u8, f, "settings")) {
            part.mutex.lockUncancelable(io);
            defer part.mutex.unlock(io);
            return r.reply(.{ .string = try json.stringifyAlloc(a, part.start.settings) });
        }
        if (eql(u8, f, "log")) {
            var message = r.str(1);
            var chars: usize = 0;
            var i: usize = 0;
            while (i < message.len and chars < 4000) : (chars += 1) {
                i += std.unicode.utf8ByteSequenceLength(message[i]) catch 1;
            }
            message = message[0..@min(i, message.len)];
            var lines = std.mem.splitScalar(u8, message, '\n');
            while (lines.next()) |raw| {
                if (lines.peek() == null and raw.len == 0) break;
                say("plugin {s} ({s}): {s}", .{ part.id, r.str(0), std.mem.trimEnd(u8, raw, "\r") });
            }
            return r.reply(null);
        }
        return error.UnknownImport;
    }
    if (eql(u8, r.iface, "gasho:plugin/daemons")) {
        const world = &part.parts.world;
        if (eql(u8, f, "all")) return r.reply(try world.servers(io, a, part.id));
        if (eql(u8, f, "sessions")) return r.reply(try world.allSessions(io, a));
        if (eql(u8, f, "worktrees")) return r.reply(try world.allWorktrees(io, a));
        part.mutex.lockUncancelable(io);
        defer part.mutex.unlock(io);
        if (eql(u8, f, "[constructor]call-options")) {
            part.next_option += 1;
            try part.options.put(gpa, part.next_option, .{});
            return r.reply(try json.from(a, .{ .rep = part.next_option }));
        }
        const o = part.options.getPtr(r.rep(0)) orelse return error.UnknownResource;
        if (eql(u8, f, "[method]call-options.set-summary")) {
            const summary = try gpa.dupe(u8, r.str(1));
            if (o.summary) |old| gpa.free(old);
            o.summary = summary;
            return r.reply(null);
        }
        if (eql(u8, f, "[method]call-options.set-timeout-ms")) {
            o.timeout_ms = std.math.cast(u32, json.Value.asU64(r.arg(1)) orelse 0);
            return r.reply(null);
        }
        return error.UnknownImport;
    }
    if (eql(u8, r.iface, "gasho:plugin/shared") and eql(u8, f, "get")) {
        part.mutex.lockUncancelable(io);
        defer part.mutex.unlock(io);
        const found: json.Value = if (part.start.shared.get(r.str(0))) |v|
            .{ .string = try json.stringifyAlloc(a, v) }
        else
            .null;
        return r.reply(try okValue(a, found));
    }
    if (eql(u8, r.iface, "gasho:plugin/ui-host")) {
        // Only a view it has: a name of its own making is of no page.
        if (eql(u8, f, "invalidate")) {
            if (part.ui.has(r.str(0))) try part.redraws.view(r.str(0));
            return r.reply(null);
        }
        if (eql(u8, f, "refresh")) {
            part.redraws.contributionsChanged();
            return r.reply(null);
        }
        if (eql(u8, f, "screen-of")) {
            if (!part.ui.has(r.str(0))) return r.reply(null);
            const screen = blk: {
                part.mutex.lockUncancelable(io);
                defer part.mutex.unlock(io);
                break :blk try screens.Screen.ofView(gpa, r.str(0), &part.later, part.start.permissions);
            };
            return r.reply(try json.from(a, .{ .rep = try part.core.addScreen(screen) }));
        }
    }
    return error.UnknownImport;
}

/// daemons.call, call-with, hub-host.set-setting and shared.set: they wait for gasho-hub's answer.
fn waiting(part: *parts.Part, r: *runtime.Request) Io.Cancelable!void {
    defer r.deinit();
    wait(part, r) catch |e| switch (e) {
        error.Canceled => return error.Canceled,
        else => r.trap(@errorName(e)),
    };
}

fn wait(part: *parts.Part, r: *runtime.Request) !void {
    const a = r.arena.allocator();
    const eql = std.mem.eql;
    if (eql(u8, r.iface, "gasho:plugin/daemons")) {
        if (eql(u8, r.func, "call-with")) {
            return r.reply(try callWith(part, a, r.rep(3), r.str(0), r.str(1), r.str(2)));
        }
        return r.reply(try daemonsCall(part, a, r.str(0), r.str(1), r.str(2), .{}));
    }
    if (eql(u8, r.iface, "gasho:plugin/hub-host")) {
        return r.reply(try setSetting(part, a, r.str(0), r.str(1)));
    }
    return r.reply(try setShared(part, a, r.str(0), r.str(1)));
}

/// Whether an import was given more than given_limit.
fn tooMuch(given: []const []const u8) bool {
    var total: usize = 0;
    for (given) |v| total += v.len;
    return total > given_limit;
}

/// How large it is as JSON, in bytes: once read, a value may be written longer than it was given (1e15).
fn jsonLen(a: Allocator, v: anytype) !usize {
    return (try json.stringifyAlloc(a, try json.from(a, v))).len;
}

fn parseValue(a: Allocator, text: []const u8) !?json.Value {
    return json.parse(a, try a.dupe(u8, text)) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        else => null,
    };
}

/// daemons.call-with: the options leave the host's table with the call, whatever it comes to.
fn callWith(part: *parts.Part, a: Allocator, rep: u64, machine: []const u8, method: []const u8, params: []const u8) !json.Value {
    var options: CallOptions = taken: {
        part.mutex.lockUncancelable(part.io());
        defer part.mutex.unlock(part.io());
        break :taken (part.options.fetchRemove(rep) orelse return error.UnknownResource).value;
    };
    defer options.deinit(part.gpa());
    return daemonsCall(part, a, machine, method, params, options);
}

pub fn daemonsCall(
    part: *parts.Part,
    a: Allocator,
    machine: []const u8,
    method: []const u8,
    params_text: []const u8,
    options: CallOptions,
) !json.Value {
    const summary = options.summary orelse "";
    if (tooMuch(&.{ machine, method, params_text, summary })) return userError(a, given_too_much);
    const params = try parseValue(a, params_text) orelse return userError(a, bad_json);
    if (try jsonLen(a, .{ machine, method, params, summary }) > given_limit) return userError(a, given_too_much);
    var waiter: parts.Waiter = .{ .arena = a };
    const id = try part.parts.askDaemons(a, &waiter);
    defer part.parts.forget(id);
    part.parts.send(.{ .@"daemons.call" = .{
        .machine = machine,
        .method = method,
        .params = params,
        .plugin = part.id,
        .request_id = id,
        .summary = options.summary,
        .timeout_ms = if (options.timeout_ms) |ms| @as(i64, ms) else null,
    } });
    // The time the part gives is gasho-hub's to keep, whose answer says more: this is for one that does not come.
    const ms: u64 = if (options.timeout_ms) |t| @min(@as(u64, t) + daemons_grace_ms, daemons_wait_ms) else daemons_wait_ms;
    if (!try waiter.wait(part.io(), ms)) return userError(a, no_answer);
    if (waiter.@"error") |e| return userError(a, e);
    return okValue(a, .{ .string = try json.stringifyAlloc(a, waiter.result orelse .null) });
}

fn setSetting(part: *parts.Part, a: Allocator, name: []const u8, text: []const u8) !json.Value {
    if (tooMuch(&.{ name, text })) return userError(a, given_too_much);
    const value = try parseValue(a, text) orelse return userError(a, bad_json);
    if (try jsonLen(a, .{ name, value }) > given_limit) return userError(a, given_too_much);
    var waiter: parts.Waiter = .{ .arena = a };
    const id = try part.parts.askSet(a, "setting", &waiter);
    defer part.parts.forget(id);
    part.parts.send(.{ .@"plugin.setting.set" = .{ .key = name, .plugin = part.id, .request_id = id, .value = value } });
    // What it is set to comes with plugin.settings, as when the person sets it.
    if (!try waiter.wait(part.io(), set_wait_ms)) return userError(a, no_answer);
    if (waiter.@"error") |e| return userError(a, e);
    return okValue(a, .null);
}

fn setShared(part: *parts.Part, a: Allocator, key: []const u8, text: []const u8) !json.Value {
    if (tooMuch(&.{ key, text })) return userError(a, given_too_much);
    const value = try parseValue(a, text) orelse return userError(a, bad_json);
    if (try jsonLen(a, value) > shared_limit) return userError(a, shared_too_large);
    if (try jsonLen(a, key) > given_limit) return userError(a, given_too_much);
    var waiter: parts.Waiter = .{ .arena = a };
    const id = try part.parts.askSet(a, "shared", &waiter);
    defer part.parts.forget(id);
    part.parts.send(.{ .@"plugin.shared.set" = .{ .key = key, .plugin = part.id, .request_id = id, .value = value } });
    if (!try waiter.wait(part.io(), set_wait_ms)) return userError(a, no_answer);
    if (waiter.@"error") |e| return userError(a, e);
    try part.keepShared(key, value);
    return okValue(a, .null);
}

/// The guest dropped a resource of the host's.
pub fn onDropped(ctx: *anyopaque, kind: []const u8, rep: u64) void {
    const part: *parts.Part = @ptrCast(@alignCast(ctx));
    if (std.mem.endsWith(u8, kind, "#call-options")) {
        part.mutex.lockUncancelable(part.io());
        defer part.mutex.unlock(part.io());
        if (part.options.fetchRemove(rep)) |e| e.value.deinit(part.gpa());
        return;
    }
    part.core.dropped(kind, rep);
}

pub fn onLog(ctx: *anyopaque, stream: []const u8, line: []const u8) void {
    const part: *parts.Part = @ptrCast(@alignCast(ctx));
    say("plugin {s} ({s}): {s}", .{ part.id, stream, line });
}

const testing = std.testing;

/// gasho-hub, which answers every call.
const Hub = struct {
    parts: *parts.HubParts,

    fn send(ctx: *anyopaque, m: protocol.PluginHostToHub) void {
        const h: *Hub = @ptrCast(@alignCast(ctx));
        switch (m) {
            .@"daemons.call" => |x| h.parts.daemonsResult(x.request_id, .{ .int = 1 }, null),
            else => {},
        }
    }
};

test "the options a part gives a call do not stay in the hosts table" {
    const gpa = testing.allocator;
    var arena_state: std.heap.ArenaAllocator = .init(gpa);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    var hub: Hub = undefined;
    const all = try parts.HubParts.create(gpa, testing.io, "/nonexistent/cache", .{ .ctx = &hub, .send = Hub.send });
    defer all.destroy();
    hub = .{ .parts = all };
    const start = try parts.Start.create(gpa, .{ .plugin = "p", .version = "1.0.0", .api = "2.3", .sha256 = "00", .path = "/nonexistent", .data_dir = "/nonexistent/data" });
    const part = try parts.Part.create(all, start);
    defer part.release();
    const too_much = try a.alloc(u8, given_limit + 2);
    @memset(too_much, 'n');
    too_much[0] = '"';
    too_much[too_much.len - 1] = '"';
    for ([_][]const u8{ "{}", "{", too_much }, [_]?[]const u8{ "1", null, null }) |params, expected| {
        try part.options.put(gpa, 7, .{ .summary = try gpa.dupe(u8, "#17 のラベルを変える") });
        const r = try callWith(part, a, 7, "m1", "relabel", params);
        const ok = r.get("ok");
        if (expected) |want| {
            try testing.expectEqualStrings(want, json.Value.asString(ok).?);
        } else try testing.expect(ok == null);
        try testing.expectEqual(@as(u32, 0), part.options.count());
    }
}
