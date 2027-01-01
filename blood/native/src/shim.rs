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
    let v = if n == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(p, n) }.to_vec()
    };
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
    let v = if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    };
    crate::set_result(v)
}

/// What fd is: 0 a Unix stream socket, 1 something else, -errno not open.
#[unsafe(no_mangle)]
pub extern "C" fn gn_unix_stream(fd: i32) -> i64 {
    // SAFETY: fstat, getsockname and getsockopt only fill what they are given, within the lengths given.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut st) != 0 {
            return -i64::from(std::io::Error::last_os_error().raw_os_error().unwrap_or(9));
        }
        if st.st_mode & libc::S_IFMT != libc::S_IFSOCK {
            return 1;
        }
        let mut addr: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let mut kind: libc::c_int = 0;
        let mut kind_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let unix = libc::getsockname(fd, (&raw mut addr).cast(), &mut len) == 0
            && i32::from(addr.ss_family) == libc::AF_UNIX
            && libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&raw mut kind).cast(),
                &mut kind_len,
            ) == 0
            && kind == libc::SOCK_STREAM;
        i64::from(!unix)
    }
}

/// The message of an errno, as Rust's io::Error shows it, into the result buffer; the length.
#[unsafe(no_mangle)]
pub extern "C" fn gn_os_error(code: i32) -> u64 {
    crate::set_result(std::io::Error::from_raw_os_error(code).to_string().into_bytes())
}

/// The owner and mode of a file: (uid << 32) | mode, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_owner_mode(p: *const u8, n: usize) -> i64 {
    use std::os::unix::fs::MetadataExt;
    match std::fs::metadata(unsafe { crate::text(p, n) }) {
        Ok(m) => (i64::from(m.uid()) << 32) | i64::from(m.mode()),
        Err(e) => -i64::from(e.raw_os_error().unwrap_or(5)),
    }
}

/// The most memory this process has had, in bytes.
#[unsafe(no_mangle)]
pub extern "C" fn gn_max_rss() -> u64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return 0;
    }
    let rss = u64::try_from(u.ru_maxrss).unwrap_or(0);
    // Bytes on macOS, KiB on Linux.
    if cfg!(target_os = "macos") { rss } else { rss * 1024 }
}

/// The size of a file (following links), or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_file_size(p: *const u8, n: usize) -> i64 {
    match std::fs::metadata(unsafe { crate::text(p, n) }) {
        Ok(m) => i64::try_from(m.len()).unwrap_or(i64::MAX),
        Err(e) => -i64::from(e.raw_os_error().unwrap_or(5)),
    }
}

/// A new folder `<prefix><six of its own>` that only this user can enter (mkdtemp): its path's length, or -errno.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_temp_dir(p: *const u8, n: usize) -> i64 {
    use std::os::unix::ffi::OsStringExt as _;
    let mut template = unsafe { crate::text(p, n) }.as_bytes().to_vec();
    template.extend_from_slice(b"XXXXXX\0");
    // SAFETY: a NUL-ended template mkdtemp writes within.
    if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
        return -i64::from(std::io::Error::last_os_error().raw_os_error().unwrap_or(5));
    }
    template.pop();
    let path = std::ffi::OsString::from_vec(template).into_vec();
    i64::try_from(crate::set_result(path)).unwrap_or(i64::MAX)
}
