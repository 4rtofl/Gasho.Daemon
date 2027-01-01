// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A text's syntax tree (g2rusl/src/syntax.rs). Every name is a number (`Name`). All of it is in the program's arena.

const std = @import("std");
const Allocator = std.mem.Allocator;
const catalog = @import("catalog.zig");
const Value = @import("value.zig").Value;

/// Bytes of the source.
pub const Span = struct {
    at: u32 = 0,
    len: u32 = 0,

    pub fn new(from: usize, to: usize) Span {
        return .{ .at = @intCast(from), .len = @intCast(to -| from) };
    }

    pub fn eql(a: Span, b: Span) bool {
        return a.at == b.at and a.len == b.len;
    }
};

/// A declared or given name: its place in `Names`.
pub const Name = u32;

pub const Names = struct {
    all: std.array_hash_map.String(void) = .empty,

    pub fn add(n: *Names, a: Allocator, t: []const u8) Allocator.Error!Name {
        const got = try n.all.getOrPut(a, t);
        return @intCast(got.index);
    }

    pub fn text(n: *const Names, name: Name) []const u8 {
        return n.all.keys()[name];
    }

    pub fn len(n: *const Names) usize {
        return n.all.count();
    }
};

pub const Expr = struct {
    span: Span,
    /// How deep it is nested, itself included.
    height: u16,
    kind: Kind,

    pub const Kind = union(enum) {
        literal: Value,
        /// `text ${expression}`, in pieces.
        template: []const Expr,
        list: []const Expr,
        record: []const RecordField,
        name: Name,
        field: struct { of: *const Expr, name: []const u8 },
        index: *const [2]Expr,
        not: *const Expr,
        negate: *const Expr,
        /// condition ? then : otherwise
        cond: *const [3]Expr,
        binary: struct { op: Operator, two: *const [2]Expr },
        call: Call,
        method: struct { of: *const Expr, name: []const u8, arguments: []const Expr },
        lambda: *const Lambda,
        /// What could not be read: nothing more is said of it.
        lost,
    };

    pub fn literal(e: *const Expr) ?Value {
        return switch (e.kind) {
            .literal => |v| v,
            else => null,
        };
    }

    pub fn literalText(e: *const Expr) ?[]const u8 {
        return (e.literal() orelse return null).asText();
    }

    pub fn literalNumber(e: *const Expr) ?f64 {
        return (e.literal() orelse return null).asNumber();
    }

    /// The expressions right under it.
    pub fn under(e: *const Expr) Under {
        return .{ .of = e };
    }
};

pub const Under = struct {
    of: *const Expr,
    i: usize = 0,

    pub fn len(u: Under) usize {
        return switch (u.of.kind) {
            .literal, .name, .lost => 0,
            .template, .list => |all| all.len,
            .record => |fields| fields.len,
            .field, .not, .negate => 1,
            .index, .binary => 2,
            .cond => 3,
            .call => |c| c.arguments.len,
            .method => |m| 1 + m.arguments.len,
            .lambda => |l| switch (l.body) {
                .value => 1,
                .part => 0,
            },
        };
    }

    pub fn get(u: Under, i: usize) *const Expr {
        return switch (u.of.kind) {
            .literal, .name, .lost => unreachable,
            .template, .list => |all| &all[i],
            .record => |fields| &fields[i].value,
            .field => |f| f.of,
            .not, .negate => |of| of,
            .index => |two| &two[i],
            .binary => |b| &b.two[i],
            .cond => |three| &three[i],
            .call => |c| &c.arguments[i],
            .method => |m| if (i == 0) m.of else &m.arguments[i - 1],
            .lambda => |l| &l.body.value,
        };
    }

    pub fn next(u: *Under) ?*const Expr {
        if (u.i >= u.len()) return null;
        defer u.i += 1;
        return u.get(u.i);
    }
};

pub const RecordField = struct { name: []const u8, value: Expr };

pub const Call = struct {
    name: Name,
    /// The language's own function of this name.
    function: ?catalog.Function,
    arguments: []const Expr,
};

pub const Operator = enum {
    @"or",
    @"and",
    equal,
    unequal,
    at_most,
    at_least,
    less,
    more,
    add,
    subtract,
    multiply,
    divide,
    remainder,

    pub fn written(o: Operator) []const u8 {
        return switch (o) {
            .@"or" => "||",
            .@"and" => "&&",
            .equal => "==",
            .unequal => "!=",
            .at_most => "<=",
            .at_least => ">=",
            .less => "<",
            .more => ">",
            .add => "+",
            .subtract => "-",
            .multiply => "*",
            .divide => "/",
            .remainder => "%",
        };
    }

    pub fn compares(o: Operator) bool {
        return switch (o) {
            .at_most, .at_least, .less, .more => true,
            else => false,
        };
    }
};

/// (x, y) => a value, or parts.
pub const Lambda = struct {
    parameters: []const Name,
    body: Body,
};

pub const Body = union(enum) {
    value: Expr,
    part: Element,
};

pub const Element = struct {
    name: []const u8,
    /// Its name in the tag.
    span: Span,
    /// Null when there is no such part.
    part: ?*const catalog.Part,
    attributes: []const Attribute = &.{},
    children: []const Child = &.{},
    /// Of an Each: the item's name, and its index's.
    item: ?[2]Name = null,

    pub fn attribute(el: *const Element, name: []const u8) ?*const Attribute {
        for (el.attributes) |*a| if (std.mem.eql(u8, a.name, name)) return a;
        return null;
    }

    pub fn value(el: *const Element, name: []const u8) ?*const Expr {
        const a = el.attribute(name) orelse return null;
        return &a.value;
    }

    pub fn is(el: *const Element, name: []const u8) bool {
        return std.mem.eql(u8, el.name, name);
    }
};

pub const Attribute = struct {
    name: []const u8,
    span: Span,
    value: Expr,
};

pub const Child = union(enum) {
    words: struct { text: []const u8, span: Span },
    value: Expr,
    part: Element,
};

pub const Keyword = enum {
    data,
    state,
    let,
    live,

    pub fn read(word: []const u8) ?Keyword {
        return std.meta.stringToEnum(Keyword, word);
    }

    pub fn written(k: Keyword) []const u8 {
        return @tagName(k);
    }
};

pub const Declaration = struct {
    keyword: Keyword,
    name: Name,
    /// The name.
    span: Span,
    value: Expr,

    pub fn lambda(d: *const Declaration) ?*const Lambda {
        return switch (d.value.kind) {
            .lambda => |l| l,
            else => null,
        };
    }

    /// The call of a live value's source: its name and what it is given.
    pub fn source(d: *const Declaration) ?*const Call {
        if (d.keyword != .live) return null;
        return switch (d.value.kind) {
            .call => |*c| c,
            else => null,
        };
    }
};

pub const Document = struct {
    names: Names,
    declarations: []const Declaration,
    root: ?*const Element,
    /// Something could not be read.
    lost: bool,
    /// The parts end before they are closed.
    cut: bool,

    pub fn text(d: *const Document, name: Name) []const u8 {
        return d.names.text(name);
    }
};
