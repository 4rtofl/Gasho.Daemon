// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The operations a GraphQL document holds, read as the grammar says (the October 2021 edition): enough of it to know
//! where each definition starts and ends, whatever its comments and strings say. A document this cannot read is refused:
//! GitHub might read it as something else. So is one with a block string: GitHub ends `"""\""""` sooner than the grammar
//! says, and what is a string here would be an operation there.

const std = @import("std");
const Allocator = std.mem.Allocator;

/// What an operation does to what it is asked of.
pub const Operation = enum { query, mutation, subscription };

const Token = union(enum) {
    /// `{ } ( ) [ ] : = ! | & $ @`
    mark: u8,
    /// `...`
    spread,
    name: []const u8,
    /// A string or a number: only where values are.
    value,

    fn isMark(t: ?Token, m: u8) bool {
        const x = t orelse return false;
        return x == .mark and x.mark == m;
    }
};

pub const Error = error{ Refused, OutOfMemory };

/// The operations of `document`, in their order (in `arena`); why it cannot be read otherwise (`why`). All of them
/// count, whichever `operationName` asks for. There is at least one.
pub fn operations(arena: Allocator, document: []const u8, why: *[]const u8) Error![]const Operation {
    if (std.mem.indexOf(u8, document, "\"\"\"") != null) {
        return refuse(why, "\"\"\" の文字列は使えません。値は「-f」の変数で渡してください");
    }
    var r: Reader = .{ .arena = arena, .tokens = try tokens(arena, document, why), .why = why };
    var out: std.ArrayList(Operation) = .empty;
    while (r.peek()) |t| {
        switch (t) {
            // `{ … }` alone is a query.
            .mark => |m| {
                if (m != '{') return refuse(why, other_definition);
                try r.group();
                try out.append(arena, .query);
            },
            .name => |word| {
                if (std.meta.stringToEnum(Operation, word)) |operation| {
                    _ = r.next();
                    if (r.peek()) |n| if (n == .name) {
                        _ = r.next();
                    };
                    if (Token.isMark(r.peek(), '(')) try r.group();
                    try r.directives();
                    try r.selection();
                    try out.append(arena, operation);
                } else if (std.mem.eql(u8, word, "fragment")) {
                    _ = r.next();
                    // fragment <name> on <type>
                    const n = r.next();
                    const on = r.next();
                    const kind = r.next();
                    const good = n != null and n.? == .name and on != null and on.? == .name and
                        std.mem.eql(u8, on.?.name, "on") and kind != null and kind.? == .name and
                        !std.mem.eql(u8, n.?.name, "on");
                    if (!good) return refuse(why, "fragment の形が正しくありません");
                    try r.directives();
                    try r.selection();
                } else return refuse(why, other_definition);
            },
            else => return refuse(why, other_definition),
        }
    }
    if (out.items.len == 0) return refuse(why, "query がありません");
    return out.items;
}

const other_definition = "query・mutation・fragment のほかの定義があります";

fn refuse(why: *[]const u8, text: []const u8) error{Refused} {
    why.* = text;
    return error.Refused;
}

const Reader = struct {
    arena: Allocator,
    tokens: []const Token,
    why: *[]const u8,

    fn peek(r: *const Reader) ?Token {
        return if (r.tokens.len > 0) r.tokens[0] else null;
    }

    fn next(r: *Reader) ?Token {
        const first = r.peek() orelse return null;
        r.tokens = r.tokens[1..];
        return first;
    }

    /// What is between a bracket and the one that closes it, with those inside it.
    fn group(r: *Reader) Error!void {
        var open: std.ArrayList(u8) = .empty;
        while (r.next()) |t| {
            if (t == .mark) switch (t.mark) {
                '{' => try open.append(r.arena, '}'),
                '(' => try open.append(r.arena, ')'),
                '[' => try open.append(r.arena, ']'),
                '}', ')', ']' => |m| if (open.pop() != m) return refuse(r.why, "かっこが合いません"),
                else => {},
            };
            if (open.items.len == 0) return;
        }
        return refuse(r.why, "かっこが閉じていません");
    }

    /// `@include(if: $x)`, as many as there are.
    fn directives(r: *Reader) Error!void {
        while (Token.isMark(r.peek(), '@')) {
            _ = r.next();
            const name = r.next();
            if (name == null or name.? != .name) return refuse(r.why, "@ のあとに名前がありません");
            if (Token.isMark(r.peek(), '(')) try r.group();
        }
    }

    fn selection(r: *Reader) Error!void {
        if (!Token.isMark(r.peek(), '{')) return refuse(r.why, "{ がありません");
        try r.group();
    }
};

fn isNameByte(c: u8) bool {
    return std.ascii.isAlphanumeric(c) or c == '_';
}

fn tokens(arena: Allocator, b: []const u8, why: *[]const u8) Error![]const Token {
    var out: std.ArrayList(Token) = .empty;
    var i: usize = 0;
    while (i < b.len) {
        const c = b[i];
        switch (c) {
            ' ', '\t', '\n', ',' => i += 1,
            // A lone CR ends a line, and so a comment, for some readers and not for others.
            '\r' => {
                if (i + 1 >= b.len or b[i + 1] != '\n') return refuse(why, bad_character);
                i += 2;
            },
            '#' => {
                while (i < b.len and b[i] != '\n' and b[i] != '\r') i += 1;
                if (i < b.len and b[i] == '\r' and (i + 1 >= b.len or b[i + 1] != '\n')) {
                    return refuse(why, "改行の文字が正しくありません");
                }
            },
            '"' => {
                i = try endOfString(b, i + 1, why);
                try out.append(arena, .value);
            },
            '.' => {
                if (!std.mem.startsWith(u8, b[i..], "...")) return refuse(why, bad_character);
                try out.append(arena, .spread);
                i += 3;
            },
            '{', '}', '(', ')', '[', ']', ':', '=', '!', '|', '&', '$', '@' => {
                try out.append(arena, .{ .mark = c });
                i += 1;
            },
            'a'...'z', 'A'...'Z', '_' => {
                var end = i;
                while (end < b.len and isNameByte(b[end])) end += 1;
                try out.append(arena, .{ .name = b[i..end] });
                i = end;
            },
            '0'...'9', '-' => {
                i += 1;
                while (i < b.len and (isNameByte(b[i]) or b[i] == '.' or b[i] == '+' or b[i] == '-')) i += 1;
                try out.append(arena, .value);
            },
            else => return refuse(why, bad_character),
        }
    }
    return out.items;
}

const bad_character = "使えない文字があります";

/// The end of a string that starts before `from`: on the same line, `\"` does not end it.
fn endOfString(b: []const u8, from: usize, why: *[]const u8) error{Refused}!usize {
    var i = from;
    while (i < b.len) {
        switch (b[i]) {
            '"' => return i + 1,
            '\\' => {
                if (i + 1 >= b.len or b[i + 1] == '\n' or b[i + 1] == '\r') break;
                i += 2;
            },
            '\n', '\r' => break,
            else => i += 1,
        }
    }
    return refuse(why, "文字列が閉じていません");
}
