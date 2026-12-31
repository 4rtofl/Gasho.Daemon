// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The engine of a process and its instances (wasm-host's engine.rs, groups.rs, watch.rs, sandbox.rs, over the shim).
//! One thread reads the shim's events and gives each to its instance. A request of a guest is handed to the instance's
//! `Handler`, which answers at once or from a task of the instance's `group`.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../../base/json.zig");
const log = @import("../../base/log.zig").log;
const c = @import("shim.zig");
const Why = @import("why.zig").Why;

pub const memory_limit: u64 = 512 << 20;
pub const render_limit_ms: u64 = 5000;
pub const handle_limit_ms: u64 = 60_000;
const pause_ms: u64 = 1000;
const max_table_elements: u64 = 1 << 20;
const max_memories: u64 = 8;
pub const copy_limit: u64 = 64 << 20;
const max_log_line: u64 = 16 * 1024;

/// What a guest asks of the host (one import).
pub const Request = struct {
    gpa: Allocator,
    arena: std.heap.ArenaAllocator,
    inst: *Instance,
    id: u64,
    /// The number of the call whose task group the import came from.
    call: ?u64,
    /// Without its version ("gasho:plugin/host").
    iface: []const u8,
    func: []const u8,
    args: []const json.Value,

    /// Answers it (null: a function without a result).
    pub fn reply(r: *Request, value: ?json.Value) void {
        const text = if (value) |v| json.stringifyAlloc(r.arena.allocator(), v) catch "" else "";
        _ = c.gsw_reply(r.inst.rt.host, r.inst.id, r.id, if (value != null) text.ptr else null, text.len);
    }

    /// The import traps: the instance ends.
    pub fn trap(r: *Request, message: []const u8) void {
        const z = r.arena.allocator().dupeSentinel(u8, message, 0) catch return;
        _ = c.gsw_reply_trap(r.inst.rt.host, r.inst.id, r.id, z.ptr);
    }

    pub fn deinit(r: *Request) void {
        const gpa = r.gpa;
        r.arena.deinit();
        gpa.destroy(r);
    }

    pub fn arg(r: *const Request, i: usize) json.Value {
        return if (i < r.args.len) r.args[i] else .null;
    }

    pub fn str(r: *const Request, i: usize) []const u8 {
        return json.Value.asString(r.arg(i)) orelse "";
    }

    /// The "rep" of the resource argument `i`.
    pub fn rep(r: *const Request, i: usize) u64 {
        return json.Value.asU64(r.arg(i).get("rep")) orelse 0;
    }
};

pub const Handler = struct {
    ctx: *anyopaque,
    /// Called on the event thread: must not wait. Owns `req`.
    request: *const fn (ctx: *anyopaque, req: *Request) void,
    /// The guest dropped a resource of the host's (rep not 0).
    dropped: *const fn (ctx: *anyopaque, kind: []const u8, rep: u64) void,
    /// A line the guest wrote to stdout or stderr.
    log: *const fn (ctx: *anyopaque, stream: []const u8, line: []const u8) void,
    /// The "stream-*" events (the streams of a command).
    stream: ?*const fn (ctx: *anyopaque, inst: *Instance, event: json.Value) void = null,
};

/// The permission of a call to write (groups.rs).
pub const Write = struct {
    /// What the person did in a view or a contribution; else a method of kind "write".
    screen: bool,
    /// The message that asked for it (owned).
    request: []const u8,
    until: Io.Timestamp,
};

/// A call under way. Two hold it: the event thread until it is done, and the caller.
pub const Call = struct {
    gpa: Allocator,
    arena: std.heap.ArenaAllocator,
    done: Io.Event = .unset,
    refs: std.atomic.Value(u32) = .init(2),
    number: u64 = 0,
    /// The result, when it did not fail.
    ok: ?json.Value = null,
    /// The shim's WHY of a call that failed.
    err: ?json.Value = null,

    pub fn wait(call: *Call, io: Io) Io.Cancelable!void {
        try call.done.wait(io);
    }

    pub fn waitTimeout(call: *Call, io: Io, ms: u64) (Io.Cancelable || error{Timeout})!void {
        try call.done.waitTimeout(io, .{ .duration = .{ .raw = .fromMilliseconds(@intCast(ms)), .clock = .awake } });
    }

    /// Whether the call failed because its arguments could not be taken or the instance was closed by the host: neither
    /// ends the instance.
    pub fn harmless(call: *const Call) bool {
        const e = call.err orelse return false;
        return (json.Value.asBool(e.get("args")) orelse false) or (json.Value.asBool(e.get("closed")) orelse false);
    }

    pub fn release(call: *Call) void {
        if (call.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = call.gpa;
        call.arena.deinit();
        gpa.destroy(call);
    }
};

pub const Instance = struct {
    rt: *Runtime,
    id: u64 = 0,
    handler: Handler,
    mutex: Io.Mutex = .init,
    calls: std.AutoHashMapUnmanaged(u64, *Call) = .empty,
    writes: std.AutoHashMapUnmanaged(u64, Write) = .empty,
    /// The tasks of the imports that wait.
    group: Io.Group = .init,
    instantiated: Io.Event = .unset,
    /// Why it was not instantiated.
    start_error: ?Why = null,
    ended: Io.Event = .unset,
    /// Why it ended (null: closed by the host).
    why: ?Why = null,
    closed: std.atomic.Value(bool) = .init(false),

    /// Waits until it is instantiated; error.Failed with `start_error`.
    pub fn ready(inst: *Instance) (Io.Cancelable || error{Failed})!void {
        try inst.instantiated.wait(inst.rt.io);
        if (inst.start_error != null) return error.Failed;
    }

    /// Calls an export; `release` the Call. `limit_ms`: how long this call's code may run at a time (0: render_limit).
    pub fn call(
        inst: *Instance,
        iface: [:0]const u8,
        func: [:0]const u8,
        args: []const json.Value,
        limit_ms: u64,
        write: ?Write,
    ) !*Call {
        const gpa = inst.rt.gpa;
        const io = inst.rt.io;
        const made = try gpa.create(Call);
        made.* = .{ .gpa = gpa, .arena = .init(gpa), .number = inst.rt.next_call.fetchAdd(1, .monotonic) };
        errdefer {
            made.arena.deinit();
            gpa.destroy(made);
        }
        var scratch: std.heap.ArenaAllocator = .init(gpa);
        defer scratch.deinit();
        var list: json.Array = .empty;
        try list.appendSlice(scratch.allocator(), args);
        const text = try json.stringifyAlloc(scratch.allocator(), .{ .array = list });
        {
            inst.mutex.lockUncancelable(io);
            defer inst.mutex.unlock(io);
            try inst.calls.put(gpa, made.number, made);
            if (write) |w| {
                const owned = try gpa.dupe(u8, w.request);
                try inst.writes.put(gpa, made.number, .{ .screen = w.screen, .request = owned, .until = w.until });
            }
        }
        if (c.gsw_call(inst.rt.host, inst.id, made.number, iface.ptr, func.ptr, text.ptr, text.len, limit_ms) != 0) {
            const last = std.mem.span(c.gsw_last_error() orelse "call failed");
            inst.fail(made.number, last);
        }
        return made;
    }

    /// Drops a resource the guest made ({"$res":handle}); `release` the Call.
    pub fn drop(inst: *Instance, handle: u64) !*Call {
        const gpa = inst.rt.gpa;
        const made = try gpa.create(Call);
        made.* = .{ .gpa = gpa, .arena = .init(gpa), .number = inst.rt.next_call.fetchAdd(1, .monotonic) };
        {
            inst.mutex.lockUncancelable(inst.rt.io);
            defer inst.mutex.unlock(inst.rt.io);
            try inst.calls.put(gpa, made.number, made);
        }
        if (c.gsw_drop(inst.rt.host, inst.id, made.number, handle) != 0) inst.fail(made.number, "drop failed");
        return made;
    }

    /// The call could not even be asked of the shim: it is answered here.
    fn fail(inst: *Instance, number: u64, message: []const u8) void {
        const io = inst.rt.io;
        inst.mutex.lockUncancelable(io);
        const entry = inst.calls.fetchRemove(number);
        inst.mutex.unlock(io);
        const call_ = (entry orelse return).value;
        var o = json.empty_object;
        const a = call_.arena.allocator();
        json.put(a, &o, "message", .{ .string = a.dupe(u8, message) catch "" }) catch {};
        json.put(a, &o, "closed", .{ .bool = true }) catch {};
        call_.err = o;
        call_.done.set(io);
        call_.release();
    }

    /// What the code running in `number`'s task group came of, when it is of a call that may write. The returned
    /// request is in `arena`.
    pub fn mayWrite(inst: *Instance, arena: Allocator, number: ?u64) Allocator.Error!?Write {
        const n = number orelse return null;
        inst.mutex.lockUncancelable(inst.rt.io);
        defer inst.mutex.unlock(inst.rt.io);
        const w = inst.writes.get(n) orelse return null;
        if (w.until.untilNow(inst.rt.io, .awake).nanoseconds >= 0) return null;
        return .{ .screen = w.screen, .request = try arena.dupe(u8, w.request), .until = w.until };
    }

    /// The permission of a call to write ends.
    pub fn endWrite(inst: *Instance, number: u64) void {
        inst.mutex.lockUncancelable(inst.rt.io);
        defer inst.mutex.unlock(inst.rt.io);
        if (inst.writes.fetchRemove(number)) |e| inst.rt.gpa.free(e.value.request);
    }

    /// Ends it: the calls are answered. Waits for "ended" (or nothing to wait for).
    pub fn close(inst: *Instance) void {
        if (inst.closed.swap(true, .acq_rel)) return;
        const io = inst.rt.io;
        _ = c.gsw_close(inst.rt.host, inst.id);
        if (inst.start_error == null) inst.ended.waitUncancelable(io);
    }

    /// Frees it, after `close`.
    pub fn destroy(inst: *Instance) void {
        const rt = inst.rt;
        const io = rt.io;
        const gpa = rt.gpa;
        inst.close();
        inst.group.cancel(io);
        // Forgets it in the shim.
        _ = c.gsw_close(rt.host, inst.id);
        {
            rt.mutex.lockUncancelable(io);
            defer rt.mutex.unlock(io);
            _ = rt.instances.remove(inst.id);
        }
        var calls = inst.calls.valueIterator();
        while (calls.next()) |v| v.*.release();
        inst.calls.deinit(gpa);
        var writes = inst.writes.valueIterator();
        while (writes.next()) |v| gpa.free(v.request);
        inst.writes.deinit(gpa);
        if (inst.why) |w| w.deinit(gpa);
        if (inst.start_error) |w| w.deinit(gpa);
        gpa.destroy(inst);
    }
};

/// A component being compiled.
pub const Compile = struct {
    done: Io.Event = .unset,
    component: u64 = 0,
    /// Owned by the runtime's gpa.
    err: ?[]const u8 = null,
};

/// The folder of a part's WASI, and the limits of its store.
pub const Sandbox = struct {
    data_dir: []const u8,
};

pub const Runtime = struct {
    gpa: Allocator,
    io: Io,
    host: *c.Host,
    pump: ?std.Thread = null,
    wake: [2]c_int = .{ -1, -1 },
    mutex: Io.Mutex = .init,
    instances: std.AutoHashMapUnmanaged(u64, *Instance) = .empty,
    compiles: std.AutoHashMapUnmanaged(u64, *Compile) = .empty,
    next_tag: std.atomic.Value(u64) = .init(1),
    next_call: std.atomic.Value(u64) = .init(1),

    pub fn create(gpa: Allocator, io: Io, why: *[]const u8) !*Runtime {
        const host = c.gsw_host_new(null, 0) orelse {
            why.* = std.mem.span(c.gsw_last_error() orelse "gsw_host_new");
            return error.Failed;
        };
        errdefer c.gsw_host_free(host);
        const rt = try gpa.create(Runtime);
        errdefer gpa.destroy(rt);
        rt.* = .{ .gpa = gpa, .io = io, .host = host };
        if (std.c.pipe(&rt.wake) != 0) return error.Unexpected;
        errdefer for (rt.wake) |fd| {
            _ = std.c.close(fd);
        };
        for (rt.wake) |fd| _ = std.c.fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC));
        rt.pump = try std.Thread.spawn(.{}, pumpLoop, .{rt});
        return rt;
    }

    /// Ends the thread and the engine. Every instance must have been destroyed.
    pub fn destroy(rt: *Runtime) void {
        const gpa = rt.gpa;
        _ = std.c.write(rt.wake[1], "x", 1);
        if (rt.pump) |t| t.join();
        for (rt.wake) |fd| _ = std.c.close(fd);
        c.gsw_host_free(rt.host);
        rt.instances.deinit(gpa);
        rt.compiles.deinit(gpa);
        gpa.destroy(rt);
    }

    fn pumpLoop(rt: *Runtime) void {
        var fds = [2]std.c.pollfd{
            .{ .fd = c.gsw_event_fd(rt.host), .events = std.c.POLL.IN, .revents = 0 },
            .{ .fd = rt.wake[0], .events = std.c.POLL.IN, .revents = 0 },
        };
        while (true) {
            _ = std.c.poll(&fds, fds.len, -1);
            while (true) {
                var data: ?[*]u8 = null;
                var len: usize = 0;
                if (c.gsw_next_event(rt.host, &data, &len) != 1) break;
                defer c.gsw_free(data, len);
                rt.dispatch(data.?[0..len]) catch |e| log("wasm: an event was not taken: {t}", .{e});
            }
            if (fds[1].revents != 0) return;
        }
    }

    fn dispatch(rt: *Runtime, text: []const u8) !void {
        const io = rt.io;
        const gpa = rt.gpa;
        var arena: std.heap.ArenaAllocator = .init(gpa);
        // A request keeps it.
        var taken = false;
        defer if (!taken) arena.deinit();
        const a = arena.allocator();
        const v = try json.parse(a, try a.dupe(u8, text));
        const ev = json.Value.asString(v.get("ev")) orelse "";
        if (std.mem.eql(u8, ev, "compiled")) {
            const tag = json.Value.asU64(v.get("tag")) orelse return;
            rt.mutex.lockUncancelable(io);
            const entry = rt.compiles.fetchRemove(tag);
            rt.mutex.unlock(io);
            const made = (entry orelse return).value;
            made.component = json.Value.asU64(v.get("component")) orelse 0;
            if (json.Value.asString(v.get("error"))) |e| made.err = try gpa.dupe(u8, e);
            made.done.set(io);
            return;
        }
        const id = json.Value.asU64(v.get("inst")) orelse return;
        rt.mutex.lockUncancelable(io);
        const found = rt.instances.get(id);
        rt.mutex.unlock(io);
        const inst = found orelse return;
        if (std.mem.eql(u8, ev, "request")) {
            const r = try gpa.create(Request);
            r.* = .{
                .gpa = gpa,
                .arena = arena,
                .inst = inst,
                .id = json.Value.asU64(v.get("req")) orelse 0,
                .call = json.Value.asU64(v.get("call")),
                .iface = json.Value.asString(v.get("iface")) orelse "",
                .func = json.Value.asString(v.get("func")) orelse "",
                .args = json.Value.asArray(v.get("args")) orelse &.{},
            };
            taken = true;
            inst.handler.request(inst.handler.ctx, r);
            return;
        }
        if (std.mem.eql(u8, ev, "done")) {
            const number = json.Value.asU64(v.get("call")) orelse return;
            inst.mutex.lockUncancelable(io);
            const entry = inst.calls.fetchRemove(number);
            if (inst.writes.fetchRemove(number)) |e| gpa.free(e.value.request);
            inst.mutex.unlock(io);
            const call = (entry orelse return).value;
            const keep = call.arena.allocator();
            if (v.get("error")) |e| {
                call.err = try copy(keep, e);
            } else {
                call.ok = try copy(keep, v.get("ok") orelse .null);
            }
            call.done.set(io);
            call.release();
        } else if (std.mem.eql(u8, ev, "instantiated")) {
            if (v.get("error")) |e| inst.start_error = try Why.notStarted(gpa, e);
            inst.instantiated.set(io);
        } else if (std.mem.eql(u8, ev, "ended")) {
            if (v.get("error")) |e| if (e != .null) {
                inst.why = try Why.ended(gpa, e);
            };
            inst.ended.set(io);
        } else if (std.mem.eql(u8, ev, "drop")) {
            const kind = json.Value.asString(v.get("type")) orelse return;
            inst.handler.dropped(inst.handler.ctx, kind, json.Value.asU64(v.get("rep")) orelse 0);
        } else if (std.mem.eql(u8, ev, "log")) {
            const line = json.Value.asString(v.get("line")) orelse return;
            const trimmed = std.mem.trimEnd(u8, line, "\r\n");
            if (std.mem.trim(u8, trimmed, " \t\r\n").len == 0) return;
            inst.handler.log(inst.handler.ctx, json.Value.asString(v.get("stream")) orelse "stdout", trimmed);
        } else if (std.mem.startsWith(u8, ev, "stream-")) {
            if (inst.handler.stream) |f| f(inst.handler.ctx, inst, v);
        }
    }

    /// The 16 hex digits naming the folder of compiled code for this engine.
    pub fn compatKey(rt: *Runtime) [16]u8 {
        var out: [17]u8 = @splat(0);
        _ = c.gsw_compat_key(rt.host, &out);
        return out[0..16].*;
    }

    /// Compiles `bytes`. The turn-taking is the caller's (cache.zig). `why` (owned by the runtime's gpa) on failure.
    pub fn compile(rt: *Runtime, bytes: []const u8, why: *?[]const u8) !u64 {
        const io = rt.io;
        const tag = rt.next_tag.fetchAdd(1, .monotonic);
        var waiting: Compile = .{};
        {
            rt.mutex.lockUncancelable(io);
            defer rt.mutex.unlock(io);
            try rt.compiles.put(rt.gpa, tag, &waiting);
        }
        if (c.gsw_compile(rt.host, tag, bytes.ptr, bytes.len) != 0) {
            rt.mutex.lockUncancelable(io);
            _ = rt.compiles.remove(tag);
            rt.mutex.unlock(io);
            why.* = try rt.gpa.dupe(u8, std.mem.span(c.gsw_last_error() orelse "compile failed"));
            return error.Failed;
        }
        // The event thread writes into `waiting`: it is waited for also when this task is canceled.
        waiting.done.waitUncancelable(io);
        if (waiting.err) |e| {
            why.* = e;
            return error.Failed;
        }
        return waiting.component;
    }

    /// The component in the file of compiled code; null when it cannot be loaded.
    pub fn loadFile(rt: *Runtime, path: [:0]const u8) ?u64 {
        const got = c.gsw_component_load_file(rt.host, path.ptr);
        return if (got == 0) null else got;
    }

    pub fn serialize(rt: *Runtime, gpa: Allocator, component: u64) !?[]u8 {
        var data: ?[*]u8 = null;
        var len: usize = 0;
        if (c.gsw_component_serialize(rt.host, component, &data, &len) != 0) return null;
        defer c.gsw_free(data, len);
        return try gpa.dupe(u8, data.?[0..len]);
    }

    pub fn freeComponent(rt: *Runtime, component: u64) void {
        c.gsw_component_free(rt.host, component);
    }

    /// {"imports":{…},"exports":{…}} of a component.
    pub fn info(rt: *Runtime, arena: Allocator, component: u64) !json.Value {
        var data: ?[*]u8 = null;
        var len: usize = 0;
        if (c.gsw_component_info(rt.host, component, &data, &len) != 0) return error.Failed;
        defer c.gsw_free(data, len);
        return json.parse(arena, try arena.dupe(u8, data.?[0..len]));
    }

    /// A store and an instance of `component`, fenced to the data-dir, importing only what `imports` lists. Instantiated
    /// later (`Instance.ready`). `why` on failure (in `arena`).
    pub fn instantiate(
        rt: *Runtime,
        arena: Allocator,
        component: u64,
        data_dir: []const u8,
        imports: []const []const u8,
        handler: Handler,
        why: *[]const u8,
    ) !*Instance {
        const gpa = rt.gpa;
        const io = rt.io;
        const config = try json.from(arena, .{
            .limits = .{
                .memoryBytes = memory_limit,
                .tableElements = max_table_elements,
                .memories = max_memories,
                .tables = @as(u64, 1000),
                .instances = @as(u64, 1000),
                .hostcallBytes = copy_limit,
                .runMs = render_limit_ms,
                .pauseMs = pause_ms,
            },
            .wasi = .{
                .preopens = @as([]const struct { host: []const u8, guest: []const u8, readOnly: bool }, &.{
                    .{ .host = data_dir, .guest = data_dir, .readOnly = false },
                }),
                .cwd = data_dir,
                .maxLogLine = max_log_line,
            },
            .imports = imports,
        });
        const text = try json.stringifyAlloc(arena, config);
        const inst = try gpa.create(Instance);
        errdefer gpa.destroy(inst);
        inst.* = .{ .rt = rt, .handler = handler };
        // Events of it may come at once: the event thread looks it up under the lock held here.
        rt.mutex.lockUncancelable(io);
        defer rt.mutex.unlock(io);
        const id = c.gsw_instantiate(rt.host, component, text.ptr, text.len);
        if (id == 0) {
            why.* = try arena.dupe(u8, std.mem.span(c.gsw_last_error() orelse "instantiate failed"));
            return error.Failed;
        }
        inst.id = id;
        try rt.instances.put(gpa, id, inst);
        return inst;
    }
};

/// A copy of `v` in `arena`.
pub fn copy(arena: Allocator, v: json.Value) Allocator.Error!json.Value {
    return switch (v) {
        .null, .bool, .int, .uint, .float => v,
        .string => |s| .{ .string = try arena.dupe(u8, s) },
        .array => |a| blk: {
            var out: json.Array = .empty;
            try out.ensureTotalCapacity(arena, a.items.len);
            for (a.items) |i| out.appendAssumeCapacity(try copy(arena, i));
            break :blk .{ .array = out };
        },
        .object => |o| blk: {
            var out: json.Object = .empty;
            try out.ensureTotalCapacity(arena, o.count());
            for (o.keys(), o.values()) |k, x| out.putAssumeCapacity(try arena.dupe(u8, k), try copy(arena, x));
            break :blk .{ .object = out };
        },
    };
}

/// The names of the functions the components of the hosts may import, by interface (the WIT of plugin API 2.3): what is
/// not here is not linked, and a component that imports it does not start.
pub const Allowed = struct {
    iface: []const u8,
    funcs: []const []const u8,
};

/// The names of `info`'s imports that `allowed` names, as `"iface#func"`.
pub fn importsOf(arena: Allocator, info: json.Value, allowed: []const Allowed) Allocator.Error![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    const imports = info.get("imports") orelse return out.items;
    if (imports != .object) return out.items;
    for (imports.object.keys(), imports.object.values()) |name, funcs| {
        const iface = name[0 .. std.mem.indexOfScalar(u8, name, '@') orelse name.len];
        if (funcs != .object) continue;
        for (allowed) |a| {
            if (!std.mem.eql(u8, a.iface, iface)) continue;
            for (funcs.object.keys()) |f| for (a.funcs) |want| {
                if (std.mem.eql(u8, f, want)) {
                    try out.append(arena, try std.fmt.allocPrint(arena, "{s}#{s}", .{ iface, f }));
                    break;
                }
            };
        }
    }
    return out.items;
}

/// Whether the component exports the interface `iface` (without its version).
pub fn exports(info: json.Value, iface: []const u8) bool {
    const e = info.get("exports") orelse return false;
    if (e != .object) return false;
    for (e.object.keys()) |name| {
        const plain = name[0 .. std.mem.indexOfScalar(u8, name, '@') orelse name.len];
        if (std.mem.eql(u8, plain, iface)) return true;
    }
    return false;
}
