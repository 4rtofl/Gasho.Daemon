// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reads a text into its syntax tree (g2rusl/src/parse.rs). It goes on after an error where it can, so that one check
//! tells them all.

const std = @import("std");
const Allocator = std.mem.Allocator;
const catalog = @import("catalog.zig");
const diagnostic = @import("diagnostic.zig");
const limits = @import("limits.zig");
const txt = @import("text.zig");
const syntax = @import("syntax.zig");
const Value = @import("value.zig").Value;
const Problem = diagnostic.Problem;
const Span = syntax.Span;
const Name = syntax.Name;
const Expr = syntax.Expr;
const Element = syntax.Element;
const Declaration = syntax.Declaration;
const Operator = syntax.Operator;

/// `Stop`: the problem is said already; whoever can goes on after it.
const Read = error{ Stop, OutOfMemory };

/// `source` must live as long as what is read: names and texts point into it, the rest is in `a`.
pub fn parse(a: Allocator, source: []const u8, problems: *diagnostic.Problems) Allocator.Error!syntax.Document {
    var parser: Parser = .{ .a = a, .source = source, .problems = problems };
    const declarations = try parser.declarations();
    const root = try parser.root();
    return .{
        .names = parser.names,
        .declarations = declarations,
        .root = root,
        .lost = parser.lost,
        .cut = parser.cut,
    };
}

fn isWord(c: u21) bool {
    return c < 0x80 and (std.ascii.isAlphanumeric(@intCast(c)) or c == '_');
}

fn isWordStart(c: u21) bool {
    return c < 0x80 and (std.ascii.isAlphabetic(@intCast(c)) or c == '_');
}

fn isSpace(c: u21) bool {
    return txt.isWhitespace(c) or c == 0xfeff;
}

fn isTagName(c: u21) bool {
    return isWord(c) or c == '-';
}

fn isDigitOrUnder(c: u21) bool {
    return (c >= '0' and c <= '9') or c == '_';
}

fn isDigit(c: u21) bool {
    return c >= '0' and c <= '9';
}

fn notNewline(c: u21) bool {
    return c != '\n';
}

fn isBare(c: u21) bool {
    return !isSpace(c) and c != '>' and c != '/';
}

const Word = struct { word: []const u8, span: Span };

const Parser = struct {
    a: Allocator,
    source: []const u8,
    /// Always at a character's start.
    at: usize = 0,
    names: syntax.Names = .{},
    problems: *diagnostic.Problems,
    /// How deep the reading has recursed into expressions.
    depth: u16 = 0,
    /// How many tags are open, those in functions too.
    tags: usize = 0,
    lost: bool = false,
    cut: bool = false,
    /// The bytes gone over so far, those read again too.
    read: usize = 0,
    /// READING is met: nothing more is read, as at the end of the text.
    stopped: bool = false,

    fn rest(p: *const Parser) []const u8 {
        return if (p.stopped) "" else p.source[p.at..];
    }

    /// Goes on over `bytes`: the only way on, so that whatever is read again ends too.
    fn go(p: *Parser, bytes: usize) Allocator.Error!void {
        p.at += bytes;
        p.read += bytes;
        if (p.read > limits.READING and !p.stopped) {
            try p.problems.push(Problem.err("D09", .{}, "読めない所が入り組んでいるので、途中で読むのをやめました。", "ほかの誤りを直してから、もう一度検査します"));
            p.stopped = true;
            p.cut = true;
            p.lost = true;
        }
    }

    fn peek(p: *const Parser) ?u21 {
        const r = p.rest();
        return if (r.len == 0) null else txt.decode(r, 0).c;
    }

    fn after(p: *const Parser) ?u21 {
        var it = txt.chars(p.rest());
        _ = it.next() orelse return null;
        return it.next();
    }

    fn sees(p: *const Parser, text: []const u8) bool {
        return std.mem.startsWith(u8, p.rest(), text);
    }

    /// Goes over the next character.
    fn step(p: *Parser) Allocator.Error!?[]const u8 {
        const r = p.rest();
        if (r.len == 0) return null;
        const c = r[0..txt.decode(r, 0).len];
        try p.go(c.len);
        return c;
    }

    fn take(p: *Parser, text: []const u8) Allocator.Error!bool {
        const there = p.sees(text);
        if (there) try p.go(text.len);
        return there;
    }

    fn ended(p: *const Parser) bool {
        return p.rest().len == 0;
    }

    fn whileIs(p: *Parser, comptime is: fn (u21) bool) Allocator.Error![]const u8 {
        const from = p.at;
        while (p.peek()) |c| {
            if (!is(c)) break;
            _ = try p.step();
        }
        return p.source[from..p.at];
    }

    /// What is next, for a message.
    fn nextShown(p: *const Parser) []const u8 {
        const r = p.rest();
        return if (r.len == 0) "終わり" else r[0..txt.decode(r, 0).len];
    }

    /// The span of the next character.
    fn here(p: *const Parser) Span {
        const r = p.rest();
        return Span.new(p.at, p.at + if (r.len == 0) 0 else txt.decode(r, 0).len);
    }

    fn since(p: *const Parser, from: usize) Span {
        return Span.new(from, p.at);
    }

    fn print(p: *Parser, comptime fmt: []const u8, args: anytype) Allocator.Error![]const u8 {
        return std.fmt.allocPrint(p.a, fmt, args);
    }

    fn report(p: *Parser, code: []const u8, span: Span, message: []const u8, hint: []const u8) Allocator.Error!void {
        // What the end that is not one makes wrong is not the text's.
        if (!p.stopped) try p.problems.add(Problem.err(code, span, message, hint));
    }

    fn fail(p: *Parser, code: []const u8, span: Span, message: []const u8, hint: []const u8) Read {
        try p.report(code, span, message, hint);
        return error.Stop;
    }

    /// Goes over spaces and comments.
    fn space(p: *Parser) Read!void {
        while (true) {
            _ = try p.whileIs(isSpace);
            if (p.sees("//")) {
                _ = try p.whileIs(notNewline);
            } else if (p.sees("/*")) {
                const span = Span.new(p.at, p.at + 2);
                const length = std.mem.indexOf(u8, p.rest()[2..], "*/") orelse
                    return p.fail("S01", span, "コメントが閉じていません。", "*/ で閉じます");
                try p.go(2 + length + 2);
            } else {
                return;
            }
        }
    }

    // ---- expressions ----

    fn expr(p: *Parser, span: Span, kind: Expr.Kind) Read!Expr {
        var made: Expr = .{ .span = span, .height = 0, .kind = kind };
        var height: u16 = 0;
        var under = made.under();
        while (under.next()) |e| height = @max(height, e.height);
        height += 1;
        if (height > limits.EXPRESSION) return p.tooDeep(span);
        made.height = height;
        return made;
    }

    fn tooDeep(p: *Parser, span: Span) Read {
        return p.fail("D09", span, "式の入れ子が深すぎます。", "途中の値を let に分けます");
    }

    fn boxed(p: *Parser, e: Expr) Allocator.Error!*const Expr {
        const out = try p.a.create(Expr);
        out.* = e;
        return out;
    }

    /// Runs `read` one level deeper, or fails where the text is nested too deep to read.
    fn deeper(p: *Parser, comptime read: fn (*Parser) Read!Expr) Read!Expr {
        if (p.depth >= limits.EXPRESSION) return p.tooDeep(p.here());
        p.depth += 1;
        defer p.depth -= 1;
        return read(p);
    }

    fn expression(p: *Parser) Read!Expr {
        return p.deeper(conditional);
    }

    fn conditional(p: *Parser) Read!Expr {
        const test_ = try p.binary(0);
        try p.space();
        if (!p.sees("?") or p.sees("?.") or p.sees("??")) return test_;
        const from = p.at;
        try p.go(1);
        const span = p.since(from);
        const then = try p.expression();
        try p.space();
        if (!try p.take(":")) {
            return p.fail("S04", p.here(), "「条件 ? 値 : 値」の : がありません。", ": のあとに、条件が合わないときの値を書きます");
        }
        const otherwise = try p.expression();
        const three = try p.a.create([3]Expr);
        three.* = .{ test_, then, otherwise };
        return p.expr(span, .{ .cond = three });
    }

    const Found = struct { operator: Operator, length: usize, level: u8 };

    /// The operator that is next, and how tightly it binds.
    fn operator(p: *const Parser) ?Found {
        const All = struct { []const u8, Operator, u8 };
        const all = [_]All{
            .{ "||", .@"or", 0 },
            .{ "&&", .@"and", 1 },
            .{ "===", .equal, 2 },
            .{ "!==", .unequal, 2 },
            .{ "==", .equal, 2 },
            .{ "!=", .unequal, 2 },
            .{ "<=", .at_most, 3 },
            .{ ">=", .at_least, 3 },
            .{ "<", .less, 3 },
            .{ ">", .more, 3 },
            .{ "+", .add, 4 },
            .{ "-", .subtract, 4 },
            .{ "*", .multiply, 5 },
            .{ "/", .divide, 5 },
            .{ "%", .remainder, 5 },
        };
        const found = for (all) |o| {
            if (p.sees(o[0])) break o;
        } else return null;
        const after_it = p.rest()[found[0].len..];
        const next: ?u21 = if (after_it.len == 0) null else txt.decode(after_it, 0).c;
        const tag = switch (found[1]) {
            // `a />` ends a tag, and `let x = a` is followed by <Card …> on a line of its own.
            .divide => next == @as(u21, '>'),
            .less => blk: {
                var end = p.at;
                const new_line = while (end > 0) {
                    const d = txt.decodeLast(p.source, end);
                    if (!isSpace(d.c)) break false;
                    if (d.c == '\n') break true;
                    end -= d.len;
                } else false;
                break :blk next == @as(u21, '/') or
                    (next != null and next.? >= 'A' and next.? <= 'Z') or
                    (new_line and next != null and isWordStart(next.?));
            },
            else => false,
        };
        if (tag) return null;
        return .{ .operator = found[1], .length = found[0].len, .level = found[2] };
    }

    fn binary(p: *Parser, least: u8) Read!Expr {
        var left = try p.unary();
        while (true) {
            try p.space();
            const o = p.operator() orelse return left;
            if (o.level < least) return left;
            const from = p.at;
            try p.go(o.length);
            const span = p.since(from);
            const right = try p.binary(o.level + 1);
            const two = try p.a.create([2]Expr);
            two.* = .{ left, right };
            left = try p.expr(span, .{ .binary = .{ .op = o.operator, .two = two } });
        }
    }

    fn unary(p: *Parser) Read!Expr {
        try p.space();
        const from = p.at;
        if (try p.take("-")) {
            const of = try p.deeper(unary);
            const span = Span.new(from, of.span.at + of.span.len);
            // -45 is a number, so that what reads a literal sees one.
            if (of.literalNumber()) |n| return p.expr(span, .{ .literal = Value.num(-n) });
            return p.expr(Span.new(from, from + 1), .{ .negate = try p.boxed(of) });
        }
        if (p.sees("!") and !p.sees("!=")) {
            try p.go(1);
            const of = try p.deeper(unary);
            return p.expr(Span.new(from, from + 1), .{ .not = try p.boxed(of) });
        }
        return p.postfix();
    }

    fn postfix(p: *Parser) Read!Expr {
        var of = try p.primary();
        while (true) {
            try p.space();
            if (p.sees("?.") and p.rest().len > 2 and isWordStart(p.rest()[2])) {
                const span = Span.new(p.at, p.at + 2);
                try p.report("S03", span, "?. は書けません。", ". と書きます（無い値は、そのまま空になります）");
                try p.go(1);
            }
            if (p.sees(".") and p.after() != null and isWordStart(p.after().?)) {
                try p.go(1);
                const from = p.at;
                const name = try p.whileIs(isWord);
                const span = p.since(from);
                try p.space();
                const kind: Expr.Kind = if (p.sees("(")) blk: {
                    const args = try p.arguments();
                    break :blk .{ .method = .{ .of = try p.boxed(of), .name = name, .arguments = args } };
                } else .{ .field = .{ .of = try p.boxed(of), .name = name } };
                of = try p.expr(span, kind);
            } else if (p.sees("[")) {
                const from = p.at;
                try p.go(1);
                const index = try p.expression();
                try p.closed("]", Span.new(from, from + 1));
                const two = try p.a.create([2]Expr);
                two.* = .{ of, index };
                of = try p.expr(Span.new(from, from + 1), .{ .index = two });
            } else {
                return of;
            }
        }
    }

    /// Goes over `closing`, which closes what was opened at `opened`.
    fn closed(p: *Parser, closing_: []const u8, opened: Span) Read!void {
        try p.space();
        if (try p.take(closing_)) return;
        const open = p.source[opened.at..][0..opened.len];
        if (p.ended()) {
            return p.fail("S03", opened, try p.print("{s} が閉じていません。", .{open}), try p.print("{s} で閉じます", .{closing_}));
        }
        const at = p.here();
        const next = p.nextShown();
        const hint = if (p.sees("="))
            "代入は書けません。同じかどうかを比べるなら == と書きます"
        else if (p.sees("?"))
            "?? は書けません。値 ? 値 : 値 と書きます"
        else
            try p.print("{s} で閉じるか、+ や , でつなぎます", .{closing_});
        return p.fail("S03", at, try p.print("式の続きが読めません（「{s}」）。", .{next}), hint);
    }

    /// Values between `(` or `[` and `closing`, with commas between them.
    fn values(p: *Parser, closing_: []const u8, lambdas: bool) Read![]const Expr {
        const opened = Span.new(p.at, p.at + 1);
        try p.go(1);
        var out: std.ArrayList(Expr) = .empty;
        while (true) {
            try p.space();
            if (try p.take(closing_)) return out.items;
            if (p.ended()) {
                try p.closed(closing_, opened);
                return out.items;
            }
            const one = if (lambdas) try p.lambdaOrExpression() else try p.expression();
            try out.append(p.a, one);
            try p.space();
            if (!try p.take(",")) {
                try p.closed(closing_, opened);
                return out.items;
            }
        }
    }

    fn arguments(p: *Parser) Read![]const Expr {
        return p.values(")", true);
    }

    fn headWord(p: *Parser) Allocator.Error!Word {
        _ = try p.whileIs(isSpace);
        const from = p.at;
        const word: []const u8 = if (p.peek()) |c| (if (isWordStart(c)) try p.whileIs(isWord) else "") else "";
        const span = p.since(from);
        _ = try p.whileIs(isSpace);
        return .{ .word = word, .span = span };
    }

    /// The parameters of `x =>` or `(x, y) =>`, if that is next; otherwise nothing is read.
    fn lambdaHead(p: *Parser) Allocator.Error!?[]const Name {
        const from = p.at;
        var words: std.ArrayList(Word) = .empty;
        var read = false;
        if (try p.take("(")) {
            while (true) {
                const word = try p.headWord();
                if (word.word.len > 0) try words.append(p.a, word);
                if (try p.take(")")) {
                    read = true;
                    break;
                }
                if (word.word.len == 0 or !try p.take(",")) break;
            }
        } else {
            const word = try p.headWord();
            try words.append(p.a, word);
            read = word.word.len > 0;
        }
        _ = try p.whileIs(isSpace);
        if (read and try p.take("=>")) return try p.parameters(words.items);
        p.at = from;
        return null;
    }

    /// The names a function takes: a few, and each once.
    fn parameters(p: *Parser, all: []const Word) Allocator.Error![]const Name {
        var words = all;
        if (words.len > limits.PARAMETERS) {
            const message = try p.print("関数の引数が多すぎます（{d} 個まで）。", .{limits.PARAMETERS});
            try p.report("D09", words[limits.PARAMETERS].span, message, "{ 名前: 値 } にまとめて渡します");
            words = words[0..limits.PARAMETERS];
        }
        for (words, 0..) |w, i| {
            for (words[0..i]) |before| {
                if (std.mem.eql(u8, before.word, w.word)) {
                    const message = try p.print("引数の「{s}」が 2 つあります。", .{w.word});
                    try p.report("T05", w.span, message, "どちらかの名前を変えます");
                    break;
                }
            }
        }
        const out = try p.a.alloc(Name, words.len);
        for (words, out) |w, *n| n.* = try p.names.add(p.a, w.word);
        return out;
    }

    fn lambdaOrExpression(p: *Parser) Read!Expr {
        return p.deeper(lambdaOrConditional);
    }

    fn lambdaOrConditional(p: *Parser) Read!Expr {
        try p.space();
        const from = p.at;
        const params = try p.lambdaHead() orelse return p.conditional();
        const span = p.since(from);
        try p.space();
        if (p.sees("{")) {
            return p.fail("S05", p.here(), "=> の後ろに { } の中身は書けません。", "値になる式を 1 つ書きます。{ } の値は ({ … }) と囲みます");
        }
        // Parts may be in ( ), as in JSX.
        const before = p.at;
        const held = try p.take("(");
        if (held) try p.space();
        var body: syntax.Body = undefined;
        if (p.seesTag()) {
            var open: std.ArrayList([]const u8) = .empty;
            const el = try p.element(&open);
            if (p.cut) return error.Stop;
            if (held) try p.closed(")", Span.new(before, before + 1));
            body = .{ .part = el };
        } else {
            p.at = before;
            body = .{ .value = try p.expression() };
        }
        const made = try p.a.create(syntax.Lambda);
        made.* = .{ .parameters = params, .body = body };
        return p.expr(span, .{ .lambda = made });
    }

    fn seesTag(p: *const Parser) bool {
        if (!p.sees("<")) return false;
        const c = p.after() orelse return false;
        return c < 0x80 and std.ascii.isAlphabetic(@intCast(c));
    }

    fn primary(p: *Parser) Read!Expr {
        try p.space();
        const from = p.at;
        const c = p.peek() orelse
            return p.fail("S03", Span.new(from, from), "式の途中で終わっています。", "値を書いて、開いたものを閉じます");
        switch (c) {
            '"', '\'' => return p.string(),
            '`' => return p.template(),
            '0'...'9' => return p.number(),
            '(' => {
                try p.go(1);
                const inner = try p.expression();
                try p.closed(")", Span.new(from, from + 1));
                return inner;
            },
            '[' => {
                const items = try p.values("]", false);
                return p.expr(Span.new(from, from + 1), .{ .list = items });
            },
            '{' => return p.record(),
            else => {},
        }
        if (isWordStart(c)) {
            const word = try p.whileIs(isWord);
            const span = p.since(from);
            if (std.mem.eql(u8, word, "true") or std.mem.eql(u8, word, "false")) {
                return p.expr(span, .{ .literal = .{ .flag = word[0] == 't' } });
            }
            if (std.mem.eql(u8, word, "null") or std.mem.eql(u8, word, "undefined")) {
                return p.expr(span, .{ .literal = .none });
            }
            const name = try p.names.add(p.a, word);
            try p.space();
            if (p.sees("(")) {
                const args = try p.arguments();
                return p.expr(span, .{ .call = .{ .name = name, .function = catalog.Function.fromName(word), .arguments = args } });
            }
            return p.expr(span, .{ .name = name });
        }
        const hint: []const u8 = if (p.seesTag())
            "式の中に部品は書けません。出す・出さないは <If test={条件}>、くり返しは <Each of={並び} as=\"x\"> で書きます"
        else
            "数・\"文字列\"・名前・( )・[ ]・{ } のどれかを書きます";
        const at = p.here();
        return p.fail("S03", at, try p.print("ここに式がありません（「{s}」）。", .{p.nextShown()}), hint);
    }

    fn number(p: *Parser) Read!Expr {
        const from = p.at;
        _ = try p.whileIs(isDigitOrUnder);
        if (p.sees(".") and p.after() != null and isDigit(p.after().?)) {
            try p.go(1);
            _ = try p.whileIs(isDigitOrUnder);
        }
        const mantissa = p.at;
        if (try p.take("e") or try p.take("E")) {
            _ = try p.take("+") or try p.take("-");
            if ((try p.whileIs(isDigit)).len == 0) p.at = mantissa;
        }
        const span = p.since(from);
        var clean: std.ArrayList(u8) = .empty;
        for (p.source[from..p.at]) |b| if (b != '_') try clean.append(p.a, b);
        const n = std.fmt.parseFloat(f64, clean.items) catch std.math.nan(f64);
        if (!std.math.isFinite(n)) return p.fail("S03", span, "数が大きすぎます。", "1e300 より小さい数で書きます");
        return p.expr(span, .{ .literal = Value.num(n) });
    }

    /// The character after a backslash, added to `out`.
    fn escaped(p: *Parser, out: *std.ArrayList(u8)) Allocator.Error!void {
        const c = try p.step() orelse return;
        if (std.mem.eql(u8, c, "n")) return out.append(p.a, '\n');
        if (std.mem.eql(u8, c, "t")) return out.append(p.a, '\t');
        try out.appendSlice(p.a, c);
    }

    fn string(p: *Parser) Read!Expr {
        const from = p.at;
        const quote_text = try p.step() orelse "\"";
        const quote: u21 = quote_text[0];
        var text: std.ArrayList(u8) = .empty;
        while (true) {
            const c = p.peek();
            if (c == null or c.? == '\n') {
                const span = Span.new(from, from + 1);
                const hint = try p.print("同じ行の中で {s} で閉じます。改行を入れるなら \\n と書きます", .{quote_text});
                return p.fail("S02", span, "文字列が閉じていません。", hint);
            }
            if (c.? == quote) {
                _ = try p.step();
                const span = p.since(from);
                return p.expr(span, .{ .literal = Value.str(text.items) });
            }
            if (c.? == '\\') {
                _ = try p.step();
                try p.escaped(&text);
            } else {
                try text.appendSlice(p.a, (try p.step()).?);
            }
        }
    }

    fn template(p: *Parser) Read!Expr {
        const from = p.at;
        _ = try p.step();
        var parts: std.ArrayList(Expr) = .empty;
        var text: std.ArrayList(u8) = .empty;
        var text_from = p.at;
        while (true) {
            if (p.sees("`") or p.sees("${")) {
                if (text.items.len > 0) {
                    const span = p.since(text_from);
                    const taken = text.items;
                    text = .empty;
                    try parts.append(p.a, try p.expr(span, .{ .literal = Value.str(taken) }));
                }
                if (try p.take("`")) {
                    const span = p.since(from);
                    return p.expr(span, .{ .template = parts.items });
                }
                const opened = Span.new(p.at, p.at + 2);
                try p.go(2);
                try parts.append(p.a, try p.expression());
                try p.closed("}", opened);
                text_from = p.at;
                continue;
            }
            const c = try p.step() orelse
                return p.fail("S02", Span.new(from, from + 1), "文字列が閉じていません。", "` で閉じます");
            if (std.mem.eql(u8, c, "\\")) try p.escaped(&text) else try text.appendSlice(p.a, c);
        }
    }

    fn record(p: *Parser) Read!Expr {
        const opened = Span.new(p.at, p.at + 1);
        try p.go(1);
        var fields: std.ArrayList(syntax.RecordField) = .empty;
        while (true) {
            try p.space();
            if (try p.take("}")) return p.expr(opened, .{ .record = fields.items });
            if (p.ended()) return p.fail("S03", opened, "{ が閉じていません。", "} で閉じます");
            const from = p.at;
            var key: []const u8 = undefined;
            if (p.sees("\"") or p.sees("'")) {
                key = (try p.string()).literalText() orelse "";
            } else if (p.peek() != null and isWordStart(p.peek().?)) {
                key = try p.whileIs(isWord);
            } else {
                const at = p.here();
                return p.fail("S03", at, try p.print("項目の名前が読めません（「{s}」）。", .{p.nextShown()}), "{ 名前: 値 } と書きます");
            }
            const span = p.since(from);
            try p.space();
            const value = if (try p.take(":"))
                try p.expression()
            else
                try p.expr(span, .{ .name = try p.names.add(p.a, key) });
            try fields.append(p.a, .{ .name = key, .value = value });
            try p.space();
            if (!try p.take(",")) {
                try p.closed("}", opened);
                return p.expr(opened, .{ .record = fields.items });
            }
        }
    }

    // ---- declarations ----

    fn declarations(p: *Parser) Allocator.Error![]const Declaration {
        var out: std.ArrayList(Declaration) = .empty;
        while (true) {
            p.space() catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Stop => {
                    // The comment goes on to the end.
                    p.lost = true;
                    p.at = p.source.len;
                },
            };
            if (p.ended() or p.sees("<")) return out.items;
            p.declaration(&out) catch |e| switch (e) {
                error.OutOfMemory => return error.OutOfMemory,
                error.Stop => {
                    p.lost = true;
                    try p.resume_();
                },
            };
        }
    }

    fn declarationValue(p: *Parser, keyword: syntax.Keyword, word: []const u8) Read!Expr {
        try p.space();
        if (!p.sees("=") or p.sees("==")) {
            const at = p.here();
            const hint = try p.print("{s} {s} = 値 と書きます", .{ keyword.written(), word });
            return p.fail("S06", at, try p.print("「{s}」のあとに = がありません。", .{word}), hint);
        }
        try p.go(1);
        return if (keyword == .let) p.lambdaOrExpression() else p.expression();
    }

    fn declaration(p: *Parser, out: *std.ArrayList(Declaration)) Read!void {
        const FORM = "data・state・let・live の宣言のあとに、部品を 1 つ書きます";
        var from = p.at;
        var word = try p.whileIs(isWord);
        var span = p.since(from);
        const keyword: syntax.Keyword = syntax.Keyword.read(word) orelse blk: {
            if (std.mem.eql(u8, word, "const") or std.mem.eql(u8, word, "var")) {
                try p.report("S06", span, try p.print("{s} という宣言はありません。", .{word}), "data（決まった値）・state（操作で変わる値）・let（計算した値）のどれかで書きます");
                break :blk .data;
            }
            if (word.len == 0) {
                const at = p.here();
                return p.fail("S06", at, try p.print("ここに宣言か部品がありません（「{s}」）。", .{p.nextShown()}), FORM);
            }
            return p.fail("S06", span, try p.print("「{s}」で始まる行が読めません。", .{word}), FORM);
        };
        try p.space();
        from = p.at;
        word = if (p.peek() != null and isWordStart(p.peek().?)) try p.whileIs(isWord) else "";
        if (word.len == 0) {
            const at = p.here();
            const hint = try p.print("{s} 名前 = 値 と書きます。名前は英字で始めます", .{keyword.written()});
            return p.fail("S06", at, "宣言に名前がありません。", hint);
        }
        span = p.since(from);
        const name = try p.names.add(p.a, word);
        var failed = false;
        // A name whose value cannot be read is still declared: the rest is not to say it is missing.
        const value = p.declarationValue(keyword, word) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Stop => blk: {
                failed = true;
                break :blk Expr{ .span = span, .height = 1, .kind = .lost };
            },
        };
        try out.append(p.a, .{ .keyword = keyword, .name = name, .span = span, .value = value });
        if (failed) return error.Stop;
        try p.space();
        _ = try p.take(";");
    }

    /// Goes on to the next line a declaration or a part starts.
    fn resume_(p: *Parser) Allocator.Error!void {
        while (std.mem.indexOfScalar(u8, p.rest(), '\n')) |line| {
            try p.go(line + 1);
            const next = txt.trimStartBy(p.rest(), isSpaceOnLine);
            var end: usize = 0;
            while (end < next.len and isWord(next[end])) end += 1;
            const word = next[0..end];
            const declares = syntax.Keyword.read(word) != null or std.mem.eql(u8, word, "const") or std.mem.eql(u8, word, "var");
            const tag = next.len > 1 and next[0] == '<' and std.ascii.isAlphabetic(next[1]);
            if (declares or tag) return;
        }
        p.at = p.source.len;
    }

    fn isSpaceOnLine(c: u21) bool {
        return isSpace(c) and c != '\n';
    }

    // ---- parts ----

    fn root(p: *Parser) Allocator.Error!?*const Element {
        const ONE = "宣言のあとに Card か図を 1 つ書きます";
        if (p.ended()) {
            if (!p.lost) {
                const end = Span.new(p.source.len, p.source.len);
                try p.report("S11", end, "部品がありません。", ONE);
            }
            return null;
        }
        var open: std.ArrayList([]const u8) = .empty;
        const out = try p.a.create(Element);
        out.* = try p.element(&open);
        if (p.cut) {
            p.lost = true;
            return out;
        }
        const spaced = if (p.space()) |_| true else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Stop => false,
        };
        if (spaced and !p.ended()) {
            const from = p.at;
            var line = p.rest();
            if (std.mem.indexOfScalar(u8, line, '\n')) |i| line = std.mem.trimEnd(u8, line[0..i], "\r");
            const message: []const u8 = if (p.seesTag()) "部品が 2 つ以上並んでいます。" else "部品のあとに、ほかの文があります。";
            const hint: []const u8 = if (p.seesTag()) "1 つの Card の中に入れます" else "宣言は部品の前に書き、文は Card の中に入れます";
            try p.report("S11", Span.new(from, from + line.len), message, hint);
        }
        return out;
    }

    /// The part whose `<` is next. When the text ends in it, or cannot be read on, it is what was read of it, and `cut`
    /// is set.
    fn element(p: *Parser, open: *std.ArrayList([]const u8)) Allocator.Error!Element {
        const from = p.at;
        try p.go(1);
        const name = try p.whileIs(isTagName);
        const span = Span.new(from + 1, p.at);
        var el: Element = .{ .part = catalog.find(name), .name = name, .span = span };
        if (p.tags >= limits.READ) {
            try p.report("D09", span, "部品の入れ子が深すぎます。", try p.print("{d} 段までにします", .{limits.DEPTH}));
            p.cut = true;
            return el;
        }
        if (el.name.len == 0) {
            try p.report("S07", Span.new(from, from + 1), "< のあとに部品の名前がありません。", "文の中の < は {\"<\"} と書きます");
            p.cut = true;
            return el;
        }
        p.tags += 1;
        defer p.tags -= 1;
        if (p.attributes(&el)) |between| {
            if (between) {
                try open.append(p.a, el.name);
                try p.children(&el, open);
                _ = open.pop();
            }
        } else |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Stop => p.cut = true,
        }
        return el;
    }

    /// The attributes, and the end of the tag: whether something is between its tags.
    fn attributes(p: *Parser, el: *Element) Read!bool {
        const tag = el.name;
        var list: std.ArrayList(syntax.Attribute) = .empty;
        defer el.attributes = list.items;
        while (true) {
            try p.space();
            if (p.ended()) {
                const message = try p.print("<{s}> の終わりの > がありません。", .{tag});
                return p.fail("S08", el.span, message, "/> か > で終えます");
            }
            if (try p.take("/>")) return false;
            if (try p.take(">")) return true;
            const from = p.at;
            const name = try p.whileIs(isTagName);
            if (name.len == 0) {
                const at = p.here();
                const message = try p.print("<{s}> の属性が読めません（「{s}」）。", .{ tag, p.nextShown() });
                try p.report("S08", at, message, "名前=\"文字列\" か 名前={式} と書きます");
                p.lost = true;
                _ = try p.step();
                _ = try p.whileIs(isBare);
                continue;
            }
            const span = p.since(from);
            try p.space();
            var value: Expr = undefined;
            if (try p.take("=")) {
                try p.space();
                value = try p.attributeValue(name);
            } else {
                value = try p.expr(span, .{ .literal = .{ .flag = true } });
            }
            if (std.mem.eql(u8, tag, "Each") and std.mem.eql(u8, name, "as")) {
                if (value.literalText()) |word| {
                    var all = word.len > 0 and isWordStart(word[0]);
                    for (word) |c| {
                        if (!isWord(c)) all = false;
                    }
                    if (all) {
                        const index = try p.print("{s}_index", .{word});
                        const item = try p.names.add(p.a, word);
                        el.item = .{ item, try p.names.add(p.a, index) };
                    }
                }
            }
            try list.append(p.a, .{ .name = name, .span = span, .value = value });
        }
    }

    fn attributeValue(p: *Parser, name: []const u8) Read!Expr {
        if (p.sees("\"") or p.sees("'")) return p.string();
        if (p.sees("{")) return p.braced(true);
        const from = p.at;
        _ = try p.whileIs(isBare);
        const span = p.since(from);
        try p.report("S09", span, try p.print("{s} の値を \" \" か {{ }} で囲んでいません。", .{name}), try p.print("{s}={{…}} と書きます", .{name}));
        p.lost = true;
        return p.expr(span, .lost);
    }

    fn bracedRead(p: *Parser, lambdas: bool, opened: Span) Read!Expr {
        const e = if (lambdas) try p.lambdaOrExpression() else try p.expression();
        try p.closed("}", opened);
        return e;
    }

    /// `{expression}`. One that cannot be read is gone over, where its end is found; otherwise nothing more is read.
    fn braced(p: *Parser, lambdas: bool) Read!Expr {
        const from = p.at;
        const opened = Span.new(from, from + 1);
        try p.go(1);
        return p.bracedRead(lambdas, opened) catch |e| switch (e) {
            error.OutOfMemory => error.OutOfMemory,
            error.Stop => {
                p.lost = true;
                if (p.cut) return error.Stop;
                const reached = p.at;
                p.at = from;
                const ended_ = try p.skipBraces();
                // An end before what was read is none (a brace in the words of a part): what is after it would be read
                // again, and each part in another would double that.
                if (!ended_ or p.at < reached) {
                    p.at = @max(p.at, reached);
                    return error.Stop;
                }
                return .{ .span = p.since(from), .height = 1, .kind = .lost };
            },
        };
    }

    /// Goes over `{ … }`, with what is nested in it, and its strings and comments. False when it does not end.
    fn skipBraces(p: *Parser) Allocator.Error!bool {
        var nested: usize = 0;
        var quote: ?u8 = null;
        while (try p.step()) |s| {
            const c: u8 = if (s.len == 1) s[0] else 0;
            if (quote) |q| {
                if (c == '\\') {
                    _ = try p.step();
                } else if (c == q or (c == '\n' and q != '`')) {
                    quote = null;
                }
                continue;
            }
            if (c == '/' and p.sees("/")) {
                _ = try p.whileIs(notNewline);
            } else if (c == '/' and p.sees("*")) {
                if (std.mem.indexOf(u8, p.rest()[1..], "*/")) |length| {
                    try p.go(1 + length + 2);
                } else {
                    p.at = p.source.len;
                    return false;
                }
            } else if (c == '"' or c == '\'' or c == '`') {
                quote = c;
            } else if (c == '{') {
                nested += 1;
            } else if (c == '}') {
                nested -|= 1;
                if (nested == 0) return true;
            }
        }
        return false;
    }

    fn children(p: *Parser, el: *Element, open: *std.ArrayList([]const u8)) Allocator.Error!void {
        const name = el.name;
        const words = if (el.part) |part| part.holds == .words else false;
        var text: std.ArrayList(u8) = .empty;
        var from = p.at;
        var list: std.ArrayList(syntax.Child) = .empty;
        defer el.children = list.items;
        while (true) {
            if (p.ended()) {
                try p.flush(&list, &text, from, words);
                const message = try p.print("<{s}> が閉じていません。", .{name});
                try p.report("S10", el.span, message, try p.print("</{s}> で閉じます", .{name}));
                return;
            }
            if (p.sees("</")) {
                try p.flush(&list, &text, from, words);
                if (try p.closing(el, open.items)) return;
                from = p.at;
            } else if (p.seesTag()) {
                try p.flush(&list, &text, from, words);
                const child = try p.element(open);
                try list.append(p.a, .{ .part = child });
                if (p.cut) return;
                from = p.at;
            } else if (p.sees("{")) {
                if (p.sees("{/*")) {
                    const end = std.mem.indexOf(u8, p.rest(), "*/}") orelse {
                        const span = Span.new(p.at, p.at + 3);
                        try p.report("S01", span, "コメントが閉じていません。", "*/} で閉じます");
                        p.cut = true;
                        return;
                    };
                    try p.go(end + 3);
                    continue;
                }
                try p.flush(&list, &text, from, words);
                const e = p.braced(false) catch |err| switch (err) {
                    error.OutOfMemory => return error.OutOfMemory,
                    error.Stop => {
                        p.cut = true;
                        return;
                    },
                };
                try list.append(p.a, .{ .value = e });
                from = p.at;
            } else {
                if (try p.step()) |c| try text.appendSlice(p.a, c);
            }
        }
    }

    /// Reads a closing tag: whether it ends `el`.
    fn closing(p: *Parser, el: *const Element, open: []const []const u8) Allocator.Error!bool {
        const from = p.at;
        try p.go(2);
        _ = try p.whileIs(isSpace);
        const closed_ = try p.whileIs(isTagName);
        _ = try p.whileIs(isSpace);
        const ended_ = try p.take(">");
        const span = p.since(from);
        const name = el.name;
        if (closed_.len == 0 or std.mem.eql(u8, closed_, name)) {
            if (!ended_) {
                try p.report("S08", span, try p.print("</{s}> の終わりの > がありません。", .{name}), try p.print("</{s}> と書きます", .{name}));
            }
            return true;
        }
        for (open[0 .. open.len -| 1]) |n| {
            if (!std.mem.eql(u8, n, closed_)) continue;
            const message = try p.print("<{s}> が閉じないうちに </{s}> が来ました。", .{ name, closed_ });
            try p.report("S10", el.span, message, try p.print("先に </{s}> で閉じます", .{name}));
            // It closes the one it names.
            p.at = from;
            return true;
        }
        const message = try p.print("</{s}> に合う <{s}> がありません。", .{ closed_, closed_ });
        try p.report("S10", span, message, try p.print("<{s}> を閉じるなら </{s}> です", .{ name, name }));
        return false;
    }

    /// Adds the words read since `from`: spaces and line ends are one space, as in JSX, and nothing but spaces is kept
    /// only between what is on one line.
    fn flush(p: *Parser, list: *std.ArrayList(syntax.Child), text: *std.ArrayList(u8), from_: usize, words: bool) Allocator.Error!void {
        const read = text.items;
        text.* = .empty;
        var lead: usize = 0;
        var blank = true;
        var it = txt.chars(read);
        while (it.next()) |c| {
            if (!isSpace(c)) {
                blank = false;
                break;
            }
            lead = it.at;
        }
        if (read.len == 0 or (blank and (list.items.len == 0 or std.mem.indexOfScalar(u8, read, '\n') != null))) return;
        // Between parts, a space says nothing.
        if (blank and !words and list.items.len > 0 and list.items[list.items.len - 1] == .part) return;
        var out: std.ArrayList(u8) = .empty;
        var rest_ = read;
        while (rest_.len > 0) {
            const d = txt.decode(rest_, 0);
            if (!isSpace(d.c)) {
                try out.appendSlice(p.a, rest_[0..d.len]);
            } else if (out.items.len == 0 or out.items[out.items.len - 1] != ' ') {
                try out.append(p.a, ' ');
            }
            rest_ = rest_[d.len..];
        }
        // From the first letter, for a diagnostic.
        const from = from_ + if (blank) 0 else lead;
        try list.append(p.a, .{ .words = .{ .text = out.items, .span = Span.new(from, p.at) } });
    }
};
