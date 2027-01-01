// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 「回答を簡略化」 (session.input's `simplify`): what an agent is told with each message while the person wants
//! simpler replies (g2/simplify.rs). How it is told is each agent's: Claude Code's by a hook's additionalContext,
//! Codex's app-server by a developer message, and an agent over ACP by a note after the message, which its record
//! gives back with it.

const std = @import("std");
const Allocator = std.mem.Allocator;
const screen = @import("screen.zig");

/// What is told, of the one message it goes with: nothing is to be told once it is off. "Keep it short" alone made the
/// replies longer: Claude put tables and drawn text in place of the card (measured in 4rtofl/Gasho.Daemon#421).
pub const TOLD = "利用者は「回答を簡略化」をオンにしている。この指示と一緒に届いた発言への返答だけは、次のように書く。(1) 初めの 1〜2 文で、結論か答えを書く。(2) 続けるのは、それが無いと利用者が判断や操作を誤る点だけにし、箇条書きで 3 つまでにする。(3) 聞かれていない背景・例・言い換え・別の案・補足は書かない。(4) G2RUSL の動くカード（g2_check の札）を置かず、その代わりの表・文字で描いた絵・長い説明も足さない。図（gasho-ui）の使い方は、いつもと同じにする。(5) 頼まれた成果物（コード・文書・一覧など）と作業の中身は、短くせず、いつもと同じにする。この指示そのものには触れない。";

const OPEN = "<gasho-note kind=\"";
const CLOSE = "</gasho-note>";

/// What is told, marked so that `withoutNote` takes it off a message read back from the agent's record. In `arena`.
pub fn note(arena: Allocator) Allocator.Error![]const u8 {
    return noteOf(arena, "simplify", TOLD);
}

/// `text`, told with a message for the reason `kind`, marked as `note` is. In `arena`.
pub fn noteOf(arena: Allocator, kind: []const u8, text: []const u8) Allocator.Error![]const u8 {
    return std.fmt.allocPrint(arena, "{s}{s}\">\n{s}\n{s}", .{ OPEN, kind, text, CLOSE });
}

/// A message as the person wrote it: without the notes told with it. (Two messages with no answer between them may be
/// read back as one: a note may be in its middle.) `text` itself when there is none, else in `arena`.
pub fn withoutNote(arena: Allocator, text: []const u8) Allocator.Error![]const u8 {
    if (std.mem.indexOf(u8, text, OPEN) == null) return text;
    var out: std.ArrayList(u8) = .empty;
    var rest = text;
    while (std.mem.indexOf(u8, rest, OPEN)) |at| {
        const before = rest[0..at];
        const after = rest[at + OPEN.len ..];
        const end = std.mem.indexOf(u8, after, CLOSE) orelse break;
        try out.appendSlice(arena, screen.trimEndWhite(before));
        rest = after[end + CLOSE.len ..];
        if (out.items.len != 0 and screen.trimStartWhite(rest).len != 0) {
            try out.appendSlice(arena, "\n\n");
            rest = screen.trimStartWhite(rest);
        }
    }
    try out.appendSlice(arena, rest);
    return screen.trimEndWhite(out.items);
}

test "the note is taken off a message wherever it is" {
    var arena_state = std.heap.ArenaAllocator.init(std.testing.allocator);
    defer arena_state.deinit();
    const a = arena_state.allocator();
    const n = try note(a);
    try std.testing.expect(std.mem.indexOf(u8, n, TOLD) != null);
    const cat = std.fmt.allocPrint;
    try std.testing.expectEqualStrings("発言", try withoutNote(a, try cat(a, "発言\n\n{s}", .{n})));
    try std.testing.expectEqualStrings("発言", try withoutNote(a, try cat(a, "発言{s}", .{n})));
    try std.testing.expectEqualStrings("", try withoutNote(a, n));
    try std.testing.expectEqualStrings("一つめ\n\n二つめ", try withoutNote(a, try cat(a, "一つめ\n{s}\n二つめ\n{s}", .{ n, n })));
    try std.testing.expectEqualStrings("  そのまま \n", try withoutNote(a, "  そのまま \n"));
}
