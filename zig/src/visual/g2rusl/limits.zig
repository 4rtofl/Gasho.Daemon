// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a text may take at most (g2rusl/src/limits.rs). Beyond a limit it is an error (D09), or, for a repetition, the
//! rest is left out and said to be.

/// The bytes of a text.
pub const SOURCE: usize = 32 * 1024;
/// The nodes of a tree.
pub const NODES: usize = 400;
/// The items a repetition shows; the rest is counted (`omitted`).
pub const ITEMS: usize = 200;
/// How deep parts are nested.
pub const DEPTH: usize = 12;
/// The steps of one calculation of the whole text.
pub const STEPS: u32 = 200_000;
/// The shapes and solids of a tree.
pub const SHAPES: usize = 800;
/// The uses of functions that return parts.
pub const PART_CALLS: usize = 200;
/// The names a function takes.
pub const PARAMETERS: usize = 16;
/// The buttons that send.
pub const SENDS: usize = 2;
/// How long a sound may be, in seconds.
pub const SOUND_SECONDS: f64 = 30.0;
/// The notes of a sound.
pub const NOTES: usize = 400;
/// The bytes of the texts of a tree, each as often as it is shown.
pub const TEXT: usize = 256 * 1024;
/// The characters of a unit or a currency.
pub const UNIT: usize = 40;
/// The items `range` and `scan` make.
pub const SEQUENCE: usize = 1000;
/// How far from 0 a range (`min` and `max` of a Slider or a Step) goes.
pub const RANGE: f64 = 9_007_199_254_740_991.0;
/// How many times its width a drawing or a scene may be high.
pub const TALL: f64 = 5.0;
/// How deep lists and records are nested in a value.
pub const VALUE_DEPTH: u8 = 16;
/// The bytes of a text the person's value may be.
pub const STATE_TEXT: usize = 16 * 1024;

/// How deep an expression is nested.
pub const EXPRESSION: u16 = 64;
/// How deep a calculation goes, through the functions it calls.
pub const CALLS: u32 = 128;
/// How deep parts are read.
pub const READ: usize = 40;
/// The bytes gone over to read a text.
pub const READING: usize = 16 * SOURCE;
/// The warnings kept of a text, and as many errors.
pub const PROBLEMS: usize = 200;
/// The diagnostics given at once.
pub const DIAGNOSTICS: usize = 40;
/// The values `check` tries a text with, and the steps they may take together.
pub const TRIES: usize = 24;
pub const TRY_STEPS: u32 = 2_000_000;
/// The times the values are settled in one run, and one more for each state.
pub const SETTLE: usize = 8;
