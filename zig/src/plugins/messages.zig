// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the person and the agent said, from the end of Claude Code's transcript: the sessions read it too.

const own = @import("daemon/messages.zig");

pub const tail_bytes = own.TAIL_BYTES;
pub const Message = own.Message;
pub const readTail = own.readTail;
pub const readHead = own.readHead;
pub const ofTranscript = own.ofTranscript;
pub const eachOfTranscript = own.eachOfTranscript;
pub const joined = own.joined;
pub const timeOf = own.timeOf;
