// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the person and the agent said, from the end of Claude Code's transcript (wasm_plugins/messages.rs). Only the
//! entries the session area needs are here; they are the plugins area's to write.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;

pub const tail_bytes: u64 = 1024 * 1024;

pub const Message = struct {
    id: ?[]const u8,
    /// "user" or "assistant".
    role: []const u8,
    text: []const u8,
    /// ms since the epoch.
    at: ?u64,
};

pub fn readTail(arena: Allocator, io: Io, file: []const u8, bytes: u64) ![]const u8 {
    _ = .{ arena, io, file, bytes };
    @panic("unported: wasm_plugins::messages::read_tail");
}

pub fn readHead(arena: Allocator, io: Io, file: []const u8, bytes: u64) ![]const u8 {
    _ = .{ arena, io, file, bytes };
    @panic("unported: wasm_plugins::messages::read_head");
}

pub fn ofTranscript(arena: Allocator, jsonl: []const u8) ![]const Message {
    _ = .{ arena, jsonl };
    @panic("unported: wasm_plugins::messages::of_transcript");
}

pub fn eachOfTranscript(arena: Allocator, jsonl: []const u8) ![]const Message {
    _ = .{ arena, jsonl };
    @panic("unported: wasm_plugins::messages::each_of_transcript");
}

/// The messages of the same side that follow each other, as one.
pub fn joined(arena: Allocator, said: []const Message) ![]const Message {
    _ = .{ arena, said };
    @panic("unported: wasm_plugins::messages::joined");
}

pub fn timeOf(ts: []const u8) ?u64 {
    _ = ts;
    @panic("unported: wasm_plugins::messages::time_of");
}
