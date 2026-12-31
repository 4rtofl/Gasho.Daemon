// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! gasho-plugin-host: runs the WebAssembly parts of plugins (plugin-host/), written in plugins/host/.

const std = @import("std");
const host = @import("plugins/host/main.zig");

pub fn main(init: std.process.Init.Minimal) u8 {
    return host.main(init);
}
