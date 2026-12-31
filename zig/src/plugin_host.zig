// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-plugin-host: runs the WebAssembly parts of plugins (plugin-host/). Work area "plugins": write it in plugins/
//! and hand over here. Its version is gasho-daemon's.

const std = @import("std");
const embed = @import("embed");

pub fn main(init: std.process.Init.Minimal) u8 {
    var args = init.args.iterate();
    _ = args.next();
    const arg = args.next() orelse "";
    if (std.mem.eql(u8, arg, "--version")) {
        const line = embed.daemon_version ++ "\n";
        _ = std.c.write(1, line, line.len);
        return 0;
    }
    @panic("unported: gasho-plugin-host (plugin-host/src/)");
}
