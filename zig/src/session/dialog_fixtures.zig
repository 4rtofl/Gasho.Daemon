// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The permission dialogs of dialogs/tests.rs, for the tests.

const std = @import("std");
const Allocator = std.mem.Allocator;
const fx = @import("../visual/screen_fixtures.zig");

pub const rule = fx.RULE;
pub const dashes = fx.rep("╌", 50);
pub const FIRST = "touch first-aaa.txt";
pub const SECOND = "touch second-bbb.txt";

pub const Choices = []const []const []const u8;

pub const COMMAND_CHOICES: Choices = &.{
    &.{"1. Yes"},
    &.{ "2. Yes, and always allow access to", "   /home/rg/repos/Gasho from this project" },
    &.{ "3. Yes, and switch to auto mode · auto mode", "   handles these prompts for you" },
    &.{"4. No"},
};

pub const FILE_CHOICES: Choices = &.{
    &.{"1. Yes"},
    &.{ "2. Yes, and switch to accept edits", "   (auto-approve file edits and common file", "   commands) for this session (shift+tab)" },
    &.{"3. No"},
};

/// The question and choices at the bottom of the screen, with the cursor on one: long choices wrap.
pub fn bottom(a: Allocator, question: []const []const u8, choices: Choices, cursor: usize) ![]const []const u8 {
    var out: std.ArrayList([]const u8) = .empty;
    try out.appendSlice(a, question);
    for (choices, 0..) |lines, i| {
        for (lines, 0..) |l, j| {
            const mark: []const u8 = if (j != 0) "   " else if (i == cursor) " ❯ " else "   ";
            try out.append(a, try std.mem.concat(a, u8, &.{ mark, l }));
        }
    }
    try out.append(a, " Esc to cancel · Tab to amend");
    try out.append(a, "");
    return out.items;
}

/// Claude Code 2.1.326's dialog for a command, in a pane 50 columns wide, while Claude has made two at once.
pub fn dialog(a: Allocator, cursor: usize, command: []const u8) ![]const u8 {
    var lines: std.ArrayList([]const u8) = .empty;
    try lines.appendSlice(a, &.{
        " ▐▛███▛█   Claude Code v2.1.326",
        "⏺ Bash(" ++ FIRST ++ ")",
        "  ⎿  Waiting…",
        "⏺ Bash(" ++ SECOND ++ ")",
        "  ⎿  Waiting…",
        rule,
        " Bash command",
        " Tip: auto mode handles these prompts for you —",
        " choose \"switch to auto mode\" below",
        " Create a file",
        dashes,
        try std.fmt.allocPrint(a, " {s}", .{command}),
        dashes,
    });
    try lines.appendSlice(a, try bottom(a, &.{" Do you want to proceed?"}, COMMAND_CHOICES, cursor));
    return std.mem.join(a, "\n", lines.items);
}
