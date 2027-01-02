// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::ffi::CStr;

/// This machine's name (`os.hostname()`).
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// A text of this user's entry in the user database.
fn of_user(field: impl Fn(&libc::passwd) -> *mut libc::c_char) -> Option<String> {
    // SAFETY: getpwuid returns a pointer into static storage (or null), read at once here.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        let text = field(pw.as_ref()?);
        (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
    }
}

/// The name of the user running this (`os.userInfo().username`).
pub fn user_name() -> Option<String> {
    of_user(|pw| pw.pw_name)
}

/// The login shell the user database names.
pub fn login_shell() -> Option<String> {
    of_user(|pw| pw.pw_shell)
}

/// Whether this runs with every right (root).
pub fn is_root() -> bool {
    // SAFETY: geteuid only answers.
    unsafe { libc::geteuid() == 0 }
}

/// The most memory this process has had, in bytes.
pub fn max_memory() -> u64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return 0;
    }
    let rss = u64::try_from(u.ru_maxrss).unwrap_or(0);
    // Bytes on macOS, KiB on Linux.
    if cfg!(target_os = "macos") { rss } else { rss * 1024 }
}

/// The number of the user running this.
pub fn uid() -> u32 {
    // SAFETY: getuid only answers.
    unsafe { libc::getuid() }
}
