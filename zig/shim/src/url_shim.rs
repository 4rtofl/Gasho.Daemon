// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The url crate, for the addresses the browser may open (browser/address.rs).

/// The address as `url::Url` writes it, when it parses and has a host; else null. Freed with `gs_free`.
///
/// # Safety
/// `ptr`/`len` are a string; `out_len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_url_parse(ptr: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    // SAFETY: the caller's.
    let text = String::from_utf8_lossy(unsafe { crate::bytes(ptr, len) });
    match url::Url::parse(&text) {
        Ok(u) if u.has_host() => {
            // SAFETY: the caller's.
            unsafe { crate::give(String::from(u).into_bytes(), &mut *out_len) }
        }
        _ => std::ptr::null_mut(),
    }
}
