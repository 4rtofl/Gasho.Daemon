// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a card may not send (g2rusl/src/send.rs): a card is an agent's, and is to reach no file, network or command.

const std = @import("std");
const txt = @import("text.zig");

/// Why a text is not sent from a card.
pub const RefusedSend = enum {
    /// "!…": gasho-daemon runs it in the shell.
    shell,
    /// "/name …": a command of the agent's.
    command,
    /// "@name": the agent reads the file, or what else is named so.
    file,

    /// Of a text that sends it (D21): the message and the hint.
    pub fn problem(r: RefusedSend) struct { []const u8, []const u8 } {
        return switch (r) {
            .shell => .{
                "送る文が「!」で始まるので、シェルのコマンドとして実行されます。",
                "カードからコマンドは流せません。頼むことを、言葉で書き始めます",
            },
            .command => .{
                "送る文が「/」と名前で始まるので、エージェントのコマンドとして実行されます。",
                "/compact や /model は、カードからは送れません。してほしいことを、「/」の前に言葉を置いて書きます",
            },
            .file => .{
                "送る文に「@」で始まる名前があるので、エージェントがそのファイルなどを読み込みます。",
                "「@」を付けずに、名前だけを書きます（@src/main.rs は src/main.rs）",
            },
        };
    }
};

/// Whether `c` parts words: a space of Rust's or of JavaScript's.
pub fn space(c: u21) bool {
    return txt.isWhitespace(c) or c == 0xfeff;
}

/// Whether nothing is seen of `c`.
pub fn unseen(c: u21) bool {
    return space(c) or txt.isControl(c) or switch (c) {
        0xad,
        0x34f,
        0x61c,
        0x115f...0x1160,
        0x17b4...0x17b5,
        0x180b...0x180f,
        0x200b...0x200f,
        0x202a...0x202e,
        0x2060...0x206f,
        0x3164,
        0xfe00...0xfe0f,
        0xffa0,
        0xfff0...0xfffb,
        0x1bca0...0x1bca3,
        0x1d173...0x1d17a,
        0xe0000...0xe0fff,
        => true,
        else => false,
    };
}

/// What the start of a text is, as far as it is read. In the order a set of them is looked through.
pub const Opening = union(enum) {
    /// Nothing is seen yet.
    blank,
    /// "/" alone.
    slash,
    /// "/" and a name, which may go on.
    named,
    refused: RefusedSend,
    /// Words: nothing after them runs.
    words,

    /// Its bit in a set of openings (`Openings`), in the order of its rank.
    pub fn bit(o: Opening) u8 {
        return switch (o) {
            .blank => 1 << 0,
            .slash => 1 << 1,
            .named => 1 << 2,
            .refused => |r| @as(u8, 1) << (3 + @as(u3, @backingInt(r))),
            .words => 1 << 6,
        };
    }

    pub fn ofBit(i: u3) Opening {
        return switch (i) {
            0 => .blank,
            1 => .slash,
            2 => .named,
            3 => .{ .refused = .shell },
            4 => .{ .refused = .command },
            5 => .{ .refused = .file },
            else => .words,
        };
    }

    /// Whether what comes after may still tell.
    pub fn isOpen(o: Opening) bool {
        return o == .blank or o == .slash or o == .named;
    }

    /// Reads on.
    pub fn read(start: Opening, text: []const u8) Opening {
        var self = start;
        var it = txt.chars(text);
        while (it.next()) |c| {
            switch (self) {
                .blank => self = if (unseen(c)) .blank else if (c == '!') .{ .refused = .shell } else if (c == '/') .slash else .words,
                .slash, .named => {
                    // A space ends the name; what is not seen may be dropped from it.
                    if (self == .named and space(c)) {
                        self = .{ .refused = .command };
                    } else if (unseen(c) and !space(c)) {
                        // stays
                    } else if (txt.isAlphanumeric(c) or c == '_' or c == ':' or c == '.' or c == '-') {
                        self = .named;
                    } else {
                        self = .words;
                    }
                },
                .refused, .words => return self,
            }
        }
        return self;
    }

    /// Why a text that ends here is not sent.
    pub fn end(o: Opening) ?RefusedSend {
        return switch (o) {
            .refused => |r| r,
            .named => .command,
            .blank, .slash, .words => null,
        };
    }
};

/// Whether an "@" in `text` names something to read, as Claude Code finds it.
fn namesFile(text: []const u8) bool {
    var starts = true;
    var it = txt.chars(text);
    while (it.next()) |c| {
        if (c == '@') {
            var ahead = it;
            const first = ahead.next();
            const named = starts and first != null and !space(first.?);
            var look = it;
            const quoted = while (look.next()) |n| {
                if (space(n) or !unseen(n)) break n == '"';
            } else false;
            if (named or quoted) return true;
        }
        starts = unseen(c);
    }
    return false;
}

/// `text` as a Send has it: from the first character that is seen. The end only loses its spaces.
pub fn trimmed(text: []const u8) []const u8 {
    return txt.trimEndBy(txt.trimStartBy(text, unseen), space);
}

/// Why `text` is not to be sent from a card, or null. An app asks this right before it sends.
pub fn refusedSend(text: []const u8) ?RefusedSend {
    const opening: Opening = .blank;
    if (opening.read(text).end()) |why| return why;
    return if (namesFile(text)) .file else null;
}
