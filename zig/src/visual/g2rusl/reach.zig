// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What changes with what (g2rusl/src/reach.rs): through every name a value uses, whichever of them is declared first.

const std = @import("std");
const Allocator = std.mem.Allocator;
const syntax = @import("syntax.zig");
const Name = syntax.Name;
const Expr = syntax.Expr;
const Element = syntax.Element;
const Declaration = syntax.Declaration;

const Set = std.array_hash_map.Auto(Name, void);

/// The names a value or a part uses, its functions' too. Those given inside of it (`given`) are among them: a name may
/// be both.
pub const Used = struct {
    a: Allocator,
    names: Set = .empty,
    given: Set = .empty,

    pub fn expr(u: *Used, e: *const Expr) Allocator.Error!void {
        var left: std.ArrayList(*const Expr) = .empty;
        try left.append(u.a, e);
        while (left.pop()) |x| {
            switch (x.kind) {
                .name => |name| try u.names.put(u.a, name, {}),
                .call => |c| if (c.function == null) try u.names.put(u.a, c.name, {}),
                .lambda => |lambda| {
                    for (lambda.parameters) |p| try u.given.put(u.a, p, {});
                    if (lambda.body == .part) try u.element(&lambda.body.part);
                },
                else => {},
            }
            var under = x.under();
            while (under.next()) |n| try left.append(u.a, n);
        }
    }

    pub fn element(u: *Used, el: *const Element) Allocator.Error!void {
        for (el.attributes) |*attr| try u.expr(&attr.value);
        if (el.item) |item| {
            try u.given.put(u.a, item[0], {});
            try u.given.put(u.a, item[1], {});
        }
        for (el.children) |*child| {
            switch (child.*) {
                .words => {},
                .part => |*e| try u.element(e),
                .value => |*e| try u.expr(e),
            }
        }
    }
};

/// Which declarations to start from.
pub const From = enum {
    live,
    state_or_live,

    fn takes(f: From, d: *const Declaration) bool {
        return d.keyword == .live or (f == .state_or_live and d.keyword == .state);
    }
};

/// By name: whether it changes with one of the declarations `from` takes. A name a function gives itself is taken for
/// the declared one of the same name: it may only be said to change where it does not.
pub fn reached(a: Allocator, document: *const syntax.Document, from: From) Allocator.Error![]bool {
    const n = document.names.len();
    // By name: the declarations that use it.
    const users = try a.alloc(std.ArrayList(Name), n);
    @memset(users, .empty);
    const out = try a.alloc(bool, n);
    @memset(out, false);
    var left: std.ArrayList(Name) = .empty;
    for (document.declarations) |*d| {
        var used: Used = .{ .a = a };
        try used.expr(&d.value);
        for (used.names.keys()) |name| try users[name].append(a, d.name);
        if (from.takes(d)) try left.append(a, d.name);
    }
    while (left.pop()) |name| {
        if (!out[name]) {
            out[name] = true;
            try left.appendSlice(a, users[name].items);
        }
    }
    return out;
}

/// What a text reads from the app (`live`), as `check` sees it: nothing of it is known yet.
pub const Unread = struct {
    any: bool,
    /// By name: whether it hangs on it.
    names: []const bool,
    declared: []const bool,

    pub fn init(a: Allocator, document: *const syntax.Document) Allocator.Error!Unread {
        const declared = try a.alloc(bool, document.names.len());
        @memset(declared, false);
        var any = false;
        for (document.declarations) |d| {
            declared[d.name] = true;
            if (d.keyword == .live) any = true;
        }
        return .{ .any = any, .names = try reached(a, document, .live), .declared = declared };
    }

    /// Whether what is `used` may hang on it. What a name given around it is, is not known.
    pub fn isIn(u: Unread, used: *const Used) bool {
        if (!u.any) return false;
        for (used.names.keys()) |name| {
            if (u.names[name] or (!u.declared[name] and !used.given.contains(name))) return true;
        }
        return false;
    }
};
