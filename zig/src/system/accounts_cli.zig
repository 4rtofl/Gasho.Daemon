// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon account` (account_cli.rs, 4rtofl/Gasho.Epic#715): adds, lists and removes the API connections, accounts
//! of Claude Code that reach an Anthropic-compatible API, through the control socket (account.*), so that the daemon that
//! runs the sessions takes the change at once. The API key is read from a file or standard input: given as an argument,
//! it would be seen in the list of processes and kept in the shell's history.

const std = @import("std");
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const Why = @import("../base/why.zig").Why;
const control = @import("../core/control.zig");

pub const ACCOUNT_USAGE =
    \\  account list                                     list Claude Code's accounts as JSON: an API connection says its
    \\                                                   name and model, never its URL nor its key
    \\  account add-api --name NAME --url URL --model MODEL [--context-tokens N] (--key-file FILE | --key-stdin)
    \\                                                   save an API connection (an Anthropic-compatible API at URL, with the
    \\                                                   API key read from FILE or standard input) as an account of Claude
    \\                                                   Code; `session launch --account ID` starts a session with it. URL is
    \\                                                   https, or http to this machine, a private or a Tailscale address.
    \\                                                   --context-tokens: the model's context window. Prints it as JSON
    \\  account remove <ID>                              remove an API connection with its key; refused while a session, also
    \\                                                   a hibernated one, runs with it
;

/// What `gasho-daemon account` needs: the control socket, the key's file or standard input, and where to print.
pub const AccountCli = struct {
    context: *anyopaque,
    request: *const fn (*anyopaque, Allocator, json.Value, *Why) control.Error!json.Value,
    read_file: *const fn (*anyopaque, Allocator, []const u8, *Why) control.Error![]const u8,
    read_stdin: *const fn (*anyopaque, Allocator, *Why) control.Error![]const u8,
    out: *const fn (*anyopaque, []const u8) void,
};

const VALUED = [_][]const u8{ "--name", "--url", "--model", "--context-tokens", "--key-file" };

const USAGE = "usage: gasho-daemon\n" ++ ACCOUNT_USAGE;

pub const Error = control.Error;

fn fail(a: Allocator, why: *Why, comptime fmt: []const u8, args: anytype) Error {
    return why.fail(a, fmt, args);
}

fn call(io: *const AccountCli, a: Allocator, req: json.Value, why: *Why) Error!json.Value {
    const r = try io.request(io.context, a, req, why);
    if (json.Value.asBool(r.get("ok")) != true) {
        return fail(a, why, "{s}", .{json.Value.asString(r.get("error")) orelse "no answer"});
    }
    return r;
}

fn request(a: Allocator, op: []const u8) Allocator.Error!json.Value {
    var req = json.empty_object;
    try json.put(a, &req, "op", .{ .string = op });
    return req;
}

pub fn accountCommand(a: Allocator, args: []const []const u8, io: *const AccountCli, why: *Why) Error!void {
    if (args.len == 0) return fail(a, why, "{s}", .{USAGE});
    const sub = args[0];
    const rest = args[1..];
    var values = json.empty_object;
    var key_stdin = false;
    var words: std.ArrayList([]const u8) = .empty;
    var i: usize = 0;
    while (i < rest.len) : (i += 1) {
        const arg = rest[i];
        if (std.mem.eql(u8, arg, "--key-stdin")) {
            key_stdin = true;
            continue;
        }
        if (std.mem.eql(u8, arg, "--key") or std.mem.startsWith(u8, arg, "--key=")) {
            return fail(a, why, "the API key is not taken as an argument: give --key-file FILE or --key-stdin", .{});
        }
        const valued: ?[]const u8 = for (VALUED) |k| {
            if (std.mem.eql(u8, arg, k) or (std.mem.startsWith(u8, arg, k) and arg.len > k.len and arg[k.len] == '=')) break k;
        } else null;
        if (valued) |k| {
            const v = if (std.mem.findScalar(u8, arg, '=')) |at| arg[at + 1 ..] else v: {
                i += 1;
                if (i >= rest.len) return fail(a, why, "{s} needs a value", .{k});
                break :v rest[i];
            };
            if (values.object.contains(k[2..])) return fail(a, why, "{s} is given twice", .{k});
            try json.put(a, &values, k[2..], .{ .string = v });
        } else if (std.mem.startsWith(u8, arg, "--")) {
            return fail(a, why, "unknown option: {s}\n{s}", .{ arg, USAGE });
        } else try words.append(a, arg);
    }
    const get = struct {
        fn f(v: json.Value, k: []const u8) ?[]const u8 {
            return json.Value.asString(v.get(k));
        }
    }.f;
    var shown: json.Value = undefined;
    if (std.mem.eql(u8, sub, "list")) {
        if (words.items.len > 0 or values.object.count() > 0 or key_stdin) return fail(a, why, "{s}", .{USAGE});
        const r = try call(io, a, try request(a, "account.list"), why);
        shown = r.get("accounts") orelse .{ .array = .empty };
    } else if (std.mem.eql(u8, sub, "add-api")) {
        if (words.items.len > 0) return fail(a, why, "{s}", .{USAGE});
        const name = get(values, "name") orelse return fail(a, why, "--name is needed", .{});
        const url = get(values, "url") orelse return fail(a, why, "--url is needed", .{});
        const model = get(values, "model") orelse return fail(a, why, "--model is needed", .{});
        const file = get(values, "key-file");
        const key = if (file != null and !key_stdin)
            try io.read_file(io.context, a, file.?, why)
        else if (file == null and key_stdin)
            try io.read_stdin(io.context, a, why)
        else
            return fail(a, why, "give the API key with either --key-file FILE or --key-stdin", .{});
        var req = try request(a, "account.add-api");
        try json.put(a, &req, "name", .{ .string = name });
        try json.put(a, &req, "url", .{ .string = url });
        try json.put(a, &req, "model", .{ .string = model });
        try json.put(a, &req, "key", .{ .string = key });
        if (get(values, "context-tokens")) |n| {
            const tokens = parseU64(n) orelse return fail(a, why, "--context-tokens must be a whole number, not {s}", .{n});
            try json.put(a, &req, "contextTokens", try json.from(a, tokens));
        }
        const r = try call(io, a, req, why);
        shown = r.get("account") orelse shown: {
            var id = json.empty_object;
            try json.put(a, &id, "id", r.get("id") orelse .null);
            break :shown id;
        };
    } else if (std.mem.eql(u8, sub, "remove")) {
        if (words.items.len != 1) return fail(a, why, "account remove needs the API connection's id\n{s}", .{USAGE});
        const id = words.items[0];
        if (values.object.count() > 0 or key_stdin) return fail(a, why, "{s}", .{USAGE});
        var req = try request(a, "account.remove");
        try json.put(a, &req, "id", .{ .string = id });
        _ = try call(io, a, req, why);
        shown = json.empty_object;
        try json.put(a, &shown, "id", .{ .string = id });
        try json.put(a, &shown, "removed", .{ .bool = true });
    } else return fail(a, why, "{s}", .{USAGE});
    io.out(io.context, try json.prettyAlloc(a, shown));
}

/// str::parse::<u64>: digits, with a "+" before them allowed.
fn parseU64(s: []const u8) ?u64 {
    const d = if (std.mem.startsWith(u8, s, "+")) s[1..] else s;
    if (d.len == 0) return null;
    for (d) |c| if (!std.ascii.isDigit(c)) return null;
    return std.fmt.parseInt(u64, d, 10) catch null;
}
