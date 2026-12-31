// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `shlex::split` of the Rust crate: the words of a line as the POSIX shell has them.

const std = @import("std");
const Allocator = std.mem.Allocator;

/// The words of `text`; null when it ends inside quotes or after a backslash.
pub fn split(a: Allocator, text: []const u8) Allocator.Error!?[]const []const u8 {
    var words: std.ArrayList([]const u8) = .empty;
    var i: usize = 0;
    outer: while (i < text.len) {
        switch (text[i]) {
            ' ', '\t', '\n' => {
                i += 1;
                continue;
            },
            '#' => {
                while (i < text.len and text[i] != '\n') i += 1;
                continue;
            },
            else => {},
        }
        var word: std.ArrayList(u8) = .empty;
        while (i < text.len) : (i += 1) {
            switch (text[i]) {
                ' ', '\t', '\n' => break,
                '\'' => {
                    const end = std.mem.findScalarPos(u8, text, i + 1, '\'') orelse return null;
                    try word.appendSlice(a, text[i + 1 .. end]);
                    i = end;
                },
                '"' => {
                    i += 1;
                    while (true) : (i += 1) {
                        if (i >= text.len) return null;
                        if (text[i] == '"') break;
                        if (text[i] != '\\') {
                            try word.append(a, text[i]);
                            continue;
                        }
                        i += 1;
                        if (i >= text.len) return null;
                        switch (text[i]) {
                            '$', '`', '"', '\\' => try word.append(a, text[i]),
                            '\n' => {},
                            else => try word.appendSlice(a, &.{ '\\', text[i] }),
                        }
                    }
                },
                '\\' => {
                    i += 1;
                    if (i >= text.len) return null;
                    if (text[i] != '\n') try word.append(a, text[i]);
                },
                else => |c| try word.append(a, c),
            }
        }
        try words.append(a, word.items);
        continue :outer;
    }
    return words.items;
}

test "words are split as the shell does" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const w = (try split(a, "gasho-daemon wait --for 'CI の結果' \"a \\\" b\" c\\ d # rest")).?;
    try std.testing.expectEqual(@as(usize, 6), w.len);
    try std.testing.expectEqualStrings("CI の結果", w[3]);
    try std.testing.expectEqualStrings("a \" b", w[4]);
    try std.testing.expectEqualStrings("c d", w[5]);
    try std.testing.expect(try split(a, "a 'b") == null);
    try std.testing.expect(try split(a, "a \\") == null);
}
