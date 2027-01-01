// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Glue for wasm-shim: the calls that give memory or C strings back, as this library's result buffer (gn_result_copy).

use std::ffi::CStr;

use gasho_wasm_shim::*;

/// The next event of the host into the result buffer: its length, or u64::MAX when there is none.
///
/// # Safety
/// `h` is a host from gsw_host_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_shim_next(h: *const Host) -> u64 {
    let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
    if unsafe { gsw_next_event(h, &mut p, &mut n) } != 1 {
        return u64::MAX;
    }
    take(p, n)
}

fn take(p: *mut u8, n: usize) -> u64 {
    let v = if n == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(p, n) }.to_vec() };
    unsafe { gsw_free(p, n) };
    crate::set_result(v)
}

/// The compiled code of a component: its length, or u64::MAX.
///
/// # Safety
/// `h` is a host from gsw_host_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_shim_serialize(h: *const Host, component: u64) -> u64 {
    let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
    if unsafe { gsw_component_serialize(h, component, &mut p, &mut n) } != 0 {
        return u64::MAX;
    }
    take(p, n)
}

/// The imports and exports of a component: the length, or u64::MAX.
///
/// # Safety
/// `h` is a host from gsw_host_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_shim_info(h: *const Host, component: u64) -> u64 {
    let (mut p, mut n) = (std::ptr::null_mut(), 0usize);
    if unsafe { gsw_component_info(h, component, &mut p, &mut n) } != 0 {
        return u64::MAX;
    }
    take(p, n)
}

/// The 16 hex digits naming the compiled code of this engine: 16, or u64::MAX.
///
/// # Safety
/// `h` is a host from gsw_host_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_shim_key(h: *const Host) -> u64 {
    let mut out = [0 as std::ffi::c_char; 17];
    if unsafe { gsw_compat_key(h, out.as_mut_ptr()) } != 0 {
        return u64::MAX;
    }
    let s = unsafe { CStr::from_ptr(out.as_ptr()) };
    crate::set_result(s.to_bytes().to_vec())
}

/// The message of the last call of this thread that failed.
#[unsafe(no_mangle)]
pub extern "C" fn gn_shim_error() -> u64 {
    let p = gsw_last_error();
    let v = if p.is_null() { Vec::new() } else { unsafe { CStr::from_ptr(p) }.to_bytes().to_vec() };
    crate::set_result(v)
}
