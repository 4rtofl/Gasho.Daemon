// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The functions of the C library, which Rust's f64 methods call: the same last digit on the same machine.

pub extern "c" fn sin(x: f64) f64;
pub extern "c" fn cos(x: f64) f64;
pub extern "c" fn pow(x: f64, y: f64) f64;
pub extern "c" fn fmod(x: f64, y: f64) f64;
pub extern "c" fn exp2(x: f64) f64;
pub extern "c" fn log10(x: f64) f64;
