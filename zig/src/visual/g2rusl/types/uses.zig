// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Which names a value or a part uses (g2rusl/src/types/uses.rs): what a change of a state reaches.

const std = @import("std");
const Allocator = std.mem.Allocator;
const limits = @import("../limits.zig");
const syntax = @import("../syntax.zig");
const Name = syntax.Name;
const Expr = syntax.Expr;
const Element = syntax.Element;
const Declaration = syntax.Declaration;
const Lambda = syntax.Lambda;

pub const Set = std.array_hash_map.Auto(Name, void);

pub const Uses = struct {
    a: Allocator,
    /// What is declared by a name: twice by an error.
    declared: std.AutoHashMapUnmanaged(Name, std.ArrayList(*const Declaration)) = .empty,
    /// What a function that returns parts uses otherwise than to bind it, what it is given among it. Null while it is
    /// looked for.
    within: std.AutoHashMapUnmanaged(Name, ?Set) = .empty,
    /// The functions being looked through.
    depth: u32 = 0,

    pub fn init(a: Allocator, document: *const syntax.Document) Allocator.Error!Uses {
        var u: Uses = .{ .a = a };
        for (document.declarations) |*d| {
            const got = try u.declared.getOrPut(a, d.name);
            if (!got.found_existing) got.value_ptr.* = .empty;
            try got.value_ptr.append(a, d);
        }
        return u;
    }

    /// The names `e` uses.
    pub fn of(u: *Uses, e: *const Expr) Allocator.Error!Set {
        var out: Set = .empty;
        var bound: std.ArrayList(Name) = .empty;
        try u.expr(e, &bound, &out);
        return out;
    }

    /// Every name the parts under `root` use, through the declarations they use.
    pub fn reached(u: *Uses, root: *const Element) Allocator.Error!Set {
        var out: Set = .empty;
        var bound: std.ArrayList(Name) = .empty;
        try u.element(root, &bound, &out);
        var left: std.ArrayList(Name) = .empty;
        try left.appendSlice(u.a, out.keys());
        while (left.pop()) |name| {
            const all = u.declared.get(name) orelse continue;
            for (all.items) |d| {
                var used = try u.of(&d.value);
                for (used.keys()) |n| {
                    const got = try out.getOrPut(u.a, n);
                    if (!got.found_existing) try left.append(u.a, n);
                }
            }
        }
        return out;
    }

    /// The function the text makes of this name: the last one, where there are two.
    fn function(u: *const Uses, name: Name) ?*const Lambda {
        const all = u.declared.get(name) orelse return null;
        var i = all.items.len;
        while (i > 0) {
            i -= 1;
            if (all.items[i].lambda()) |l| return l;
        }
        return null;
    }

    fn expr(u: *Uses, e: *const Expr, bound: *std.ArrayList(Name), out: *Set) Allocator.Error!void {
        switch (e.kind) {
            .name => |name| {
                if (std.mem.indexOfScalar(Name, bound.items, name) == null) try out.put(u.a, name, {});
            },
            .call => |c| {
                if (u.function(c.name) != null) try out.put(u.a, c.name, {});
            },
            .lambda => |lambda| {
                const start = bound.items.len;
                try bound.appendSlice(u.a, lambda.parameters);
                switch (lambda.body) {
                    .value => |*body| try u.expr(body, bound, out),
                    .part => |*body| try u.element(body, bound, out),
                }
                bound.shrinkRetainingCapacity(start);
                return;
            },
            else => {},
        }
        var under = e.under();
        while (under.next()) |x| try u.expr(x, bound, out);
    }

    fn element(u: *Uses, el: *const Element, bound: *std.ArrayList(Name), out: *Set) Allocator.Error!void {
        for (el.attributes) |*a| {
            if (!std.mem.eql(u8, a.name, "bind")) try u.expr(&a.value, bound, out);
        }
        const start = bound.items.len;
        if (el.item) |item| try bound.appendSlice(u.a, &item);
        for (el.children) |*child| {
            switch (child.*) {
                .words => {},
                .part => |*e| try u.element(e, bound, out),
                .value => |*e| {
                    if (e.kind == .call and u.returnsParts(e.kind.call.name)) {
                        const c = e.kind.call;
                        try out.put(u.a, c.name, {});
                        for (c.arguments, 0..) |*argument, i| {
                            // A state given only to be bound is not used by that.
                            if (argument.kind != .name or try u.usesGiven(c.name, i)) try u.expr(argument, bound, out);
                        }
                    } else {
                        try u.expr(e, bound, out);
                    }
                },
            }
        }
        bound.shrinkRetainingCapacity(start);
    }

    fn returnsParts(u: *const Uses, f: Name) bool {
        const l = u.function(f) orelse return false;
        return l.body == .part;
    }

    fn usesGiven(u: *Uses, f: Name, place: usize) Allocator.Error!bool {
        const lambda = u.function(f) orelse return true;
        if (lambda.body != .part or place >= lambda.parameters.len) return true;
        const name = lambda.parameters[place];
        if (!u.within.contains(f)) {
            // Functions go through as many others as there are.
            if (u.depth >= limits.CALLS) return true;
            try u.within.put(u.a, f, null);
            var used: Set = .empty;
            var bound: std.ArrayList(Name) = .empty;
            u.depth += 1;
            try u.element(&lambda.body.part, &bound, &used);
            u.depth -= 1;
            try u.within.put(u.a, f, used);
        }
        // Of a function that calls itself (an error of its own), it is while it is looked for.
        const used = u.within.get(f).? orelse return true;
        return used.contains(name);
    }
};
