// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! G2RUSL (Gasho Generative Response UI Structure Language, 4rtofl/Gasho.Epic#1460): the small language an agent
//! writes a reply's interactive card in. gasho-daemon checks a text with this crate, and Gasho.GPUI shows it with the
//! same one. It only calculates: no screen, file, network, clock or thread, and no knowledge of gasho-daemon.
//!
//! A text is read and checked once (`check`), and its `Program` is run as often as a value changes (`Program::run`):
//! from the person's values (`State`) and what the app knows now (`Now`), the tree of the screen (`Tree`), and from the
//! tree the same content in words (`describe`).
//!
//! A text is an agent's, so it is not trusted: whatever it is, it ends in a tree or in diagnostics, within `limits`.
//! It never panics: the release of gasho-daemon aborts on a panic, and one text would cut off every session's screen.
//!
//! - `catalog`: the parts, their attributes and the functions there are.
//! - `syntax`, `parse`: the text's syntax tree, and reading it.
//! - `types`: the checks of names, types and use.
//! - `value`, `format`, `eval`: values, how they are written, and the expressions' calculation.
//! - `tree`, `draw`: the tree of the screen, and making it.
//! - `look`: what is hard to read in a drawing.
//! - `send`: what a card may not send.
//! - `reach`: what changes with what.
//! - `state`: the person's values.
//! - `stop`: why a calculation stops.
//! - `program`: a checked text, run with the person's values and what the app knows now.
//! - `words`: the tree in words.
#![forbid(unsafe_code)]

pub mod catalog;
mod diagnostic;
mod draw;
mod eval;
mod format;
pub mod limits;
mod look;
mod parse;
mod program;
mod reach;
mod send;
mod state;
mod stop;
mod syntax;
mod ticket;
pub mod tree;
mod types;
mod value;
mod words;

pub use diagnostic::{Checked, Diagnostic, Level};
pub use format::{Format, Piece, Style, format_number};
pub use program::{Figure, Github, Kind, Live, Now, Program, Session, check};
pub use send::{RefusedSend, refused_send};
pub use state::{Refused, State};
pub use stop::{StopReason, Stopped};
pub use ticket::ticket;
pub use tree::Tree;
pub use value::{Scalar, Value};
pub use words::describe;
