// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! G2RUSL (Gasho Generative Response UI Structure Language, 4rtofl/Gasho.Epic#1460): the small language an agent
//! writes a reply's interactive card in; the Zig port of the `g2rusl` crate. It only calculates: no screen, file,
//! network, clock or thread.
//!
//! A text is read and checked once (`check`), and its `Program` is run as often as a value changes (`Program.run`):
//! from the person's values (`State`) and what the app knows now (`Now`), the tree of the screen (`Tree`), and from the
//! tree the same content in words (`describe`).
//!
//! A text is an agent's, so it is not trusted: whatever it is, it ends in a tree or in diagnostics, within `limits`.
//!
//! Memory: what these functions give is in the allocator they are given, which is to be an arena. See program.zig.

const std = @import("std");

pub const catalog = @import("catalog.zig");
pub const limits = @import("limits.zig");
pub const tree = @import("tree.zig");
const diagnostic = @import("diagnostic.zig");
const format = @import("format.zig");
const program = @import("program.zig");
const send = @import("send.zig");
const state = @import("state.zig");
const stop = @import("stop.zig");
const value = @import("value.zig");
const words = @import("words.zig");

pub const Checked = program.Checked;
pub const Diagnostic = diagnostic.Diagnostic;
pub const Level = diagnostic.Level;
pub const Format = format.Format;
pub const Piece = format.Piece;
pub const Style = format.Style;
pub const formatNumber = format.formatNumber;
pub const Figure = program.Figure;
pub const Github = program.Github;
pub const Kind = program.Kind;
pub const Live = program.Live;
pub const Now = program.Now;
pub const Outcome = program.Outcome;
pub const Program = program.Program;
pub const Session = program.Session;
pub const check = program.check;
pub const RefusedSend = send.RefusedSend;
pub const refusedSend = send.refusedSend;
pub const Refused = state.Refused;
pub const refusedOf = state.refusedOf;
pub const State = state.State;
pub const StopReason = stop.StopReason;
pub const Stopped = stop.Stopped;
pub const ticket = @import("../ticket.zig").ticket;
pub const Tree = tree.Tree;
pub const Scalar = value.Scalar;
pub const Value = value.Value;
pub const describe = words.describe;
