// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Why a calculation ends without an answer (g2rusl/src/stop.rs): a limit is met, or a value makes what may not be.

const std = @import("std");
const Allocator = std.mem.Allocator;
const diagnostic = @import("diagnostic.zig");
const format = @import("format.zig");
const Span = @import("syntax.zig").Span;

/// Why a calculation stops, with what goes into the words of it.
pub const StopReason = union(enum) {
    /// It takes more than `most` steps.
    steps: struct { most: usize },
    /// Functions call functions too deep.
    calls,
    /// `range` makes more than `most` items.
    range: struct { most: usize },
    /// `scan` goes over more than `most` items.
    scan: struct { most: usize },
    /// A unit or a currency is longer than `most` characters.
    unit: struct { most: usize },
    /// Lists and records are nested deeper than `most` in a value.
    nesting: struct { most: usize },
    /// The texts on the screen are more than `most_kb` KB together.
    text: struct { most_kb: usize },
    /// There are more than `most` parts.
    parts: struct { most: usize },
    /// Functions that return parts are used more than `most` times.
    part_calls: struct { most: usize },
    /// More than `most` buttons send.
    sends: struct { most: usize },
    /// The range of a Slider or a Step goes farther than `most` from 0.
    bounds: struct { most: f64 },
    /// Two parts are bound to the state `name`.
    shared_input: struct { name: []const u8 },
    /// A drawing or a scene has more than `most` shapes.
    shapes: struct { most: usize },
    /// A sound has more than `notes` notes, or is longer than `seconds`.
    sound: struct { notes: usize, seconds: f64 },

    pub fn code(r: StopReason) []const u8 {
        return if (r == .shared_input) "T10" else "D09";
    }

    pub fn message(r: StopReason, a: Allocator) Allocator.Error![]const u8 {
        const print = std.fmt.allocPrint;
        return switch (r) {
            .steps => |x| print(a, "計算が多すぎます（{s} 歩まで）。", .{try format.plain(a, @floatFromInt(x.most))}),
            .calls => "式が込み入りすぎています。",
            .range => |x| print(a, "range( ) で作れるのは {d} 個までです。", .{x.most}),
            .scan => |x| print(a, ".scan( ) でくり返せるのは {d} 回までです。", .{x.most}),
            .unit => |x| print(a, "単位が長すぎます（{d} 字まで）。", .{x.most}),
            .nesting => |x| print(a, "値の入れ子が深すぎます（{d} 段まで）。", .{x.most}),
            .text => |x| print(a, "画面に出す文字が多すぎます（合わせて {d} KB まで）。", .{x.most_kb}),
            .parts => |x| print(a, "部品が多すぎます（{d} 個まで）。", .{x.most}),
            .part_calls => |x| print(a, "部品を返す関数を使いすぎています（{d} 回まで）。", .{x.most}),
            .sends => |x| print(a, "会話に送るボタンは {d} つまでです。", .{x.most}),
            .bounds => |x| blk: {
                const most = try format.plain(a, x.most);
                break :blk print(a, "範囲が大きすぎます（-{s}〜{s} まで）。", .{ most, most });
            },
            .shared_input => |x| print(a, "「{s}」に 2 つの部品がつながっています。", .{x.name}),
            .shapes => |x| print(a, "絵の形が多すぎます（{d} 個まで）。", .{x.most}),
            .sound => |x| print(a, "音が長すぎます（{d} 音、{d} 秒まで）。", .{ x.notes, x.seconds }),
        };
    }

    /// How to mend the text.
    pub fn hint(r: StopReason) []const u8 {
        return switch (r) {
            .steps => "くり返しの回数か、くり返しの中の計算を減らします",
            .calls => "関数の中で関数を呼ぶ段を減らします",
            .range => "終わりを小さくするか、刻みを大きくします",
            .scan => "並びを短くします",
            .unit => "単位は「件」「KB」のように短く書き、説明は note か Text に書きます",
            .nesting => "[ ] と { } の段を減らします",
            .text => "長い文をくり返さず、1 か所に 1 度だけ書きます",
            .parts => "くり返しを減らすか、DataTable や Canvas にまとめます",
            .part_calls => "くり返しを減らすか、関数の中で <Each> を使います",
            .sends => "くり返しの外に出し、選んだものを text に入れます",
            .bounds => "min・max を小さくするか、万・億の単位で数えます",
            .shared_input => "くり返しの外に 1 つだけ置くか、部品ごとに別の state を用意します",
            .shapes => "くり返しを減らすか、Path の points で 1 つの形にまとめます",
            .sound => "短い形を作って loop でくり返します",
        };
    }
};

/// Why a tree is not made. The app keeps the last tree and says it.
pub const Stopped = struct {
    /// For the person.
    reason: StopReason,
    /// The same for the agent, with its place in the text.
    diagnostic: diagnostic.Diagnostic,
};

/// A calculation that stops, before its line and column are known.
pub const Halt = struct {
    span: Span,
    reason: StopReason,

    pub fn problem(h: Halt, a: Allocator) Allocator.Error!diagnostic.Problem {
        return diagnostic.Problem.err(h.reason.code(), h.span, try h.reason.message(a), h.reason.hint());
    }

    /// With when it stops.
    pub fn problemWhen(h: Halt, a: Allocator, when: []const u8) Allocator.Error!diagnostic.Problem {
        const message = try std.fmt.allocPrint(a, "{s}（{s}）", .{ try h.reason.message(a), when });
        return diagnostic.Problem.err(h.reason.code(), h.span, message, h.reason.hint());
    }

    pub fn stopped(h: Halt, a: Allocator, source: []const u8) Allocator.Error!Stopped {
        const p = try (try h.problem(a)).own(a);
        return .{ .reason = h.reason, .diagnostic = try p.locate(a, source) };
    }
};
