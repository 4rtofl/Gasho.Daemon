// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-terminal-host: keeps the program of one terminal (terminal-host/). Work area "terminal host": write it in
//! terminal_host/ and hand over here.

const std = @import("std");

/// The version the Rust one says (its Cargo.toml's) and the protocol of its socket.
pub const version = "0.1.0";
pub const protocol = 1;

pub fn main(init: std.process.Init.Minimal) u8 {
    var args = init.args.iterate();
    _ = args.next();
    const arg = args.next() orelse "";
    if (std.mem.eql(u8, arg, "--version")) {
        var buf: [64]u8 = undefined;
        const line = std.fmt.bufPrint(&buf, "gasho-terminal-host {s} (protocol {d})\n", .{ version, protocol }) catch unreachable;
        _ = std.c.write(1, line.ptr, line.len);
        return 0;
    }
    if (arg.len == 0) {
        const usage = "usage: gasho-terminal-host <config.json> | statusline-relay | worktree-guard-hook | question-hook <socket> | prompt-hook <socket> | chat-read-hook <attachments>\n";
        _ = std.c.write(2, usage, usage.len);
        return 2;
    }
    @panic("unported: gasho-terminal-host (terminal-host/src/)");
}
