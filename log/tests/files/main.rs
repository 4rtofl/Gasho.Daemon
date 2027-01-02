// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files a log leaves, as the programs that use this crate see them. The clock, the sizes and the folder are the
// tests' own; what needs another process runs the test again in one (common::again).
#![cfg(not(target_family = "wasm"))]
mod common;
mod mirror;
mod pages;
mod panic;
mod read;
mod sweep;
mod write;
