// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};

/// Fills `buf` from the system's random numbers. Without them nothing may go on: the secrets and the IDs made of them
/// would be known to all.
pub fn fill(buf: &mut [u8]) {
    let len = u32::try_from(buf.len()).expect("a few random bytes");
    // SAFETY: writes `len` bytes into `buf`, which has as many.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    assert!(status >= 0, "the system gave no random numbers ({status:#x})");
}
