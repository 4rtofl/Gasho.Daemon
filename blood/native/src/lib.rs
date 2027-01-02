// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Glue only: TLS (rustls, sans-IO), regular expressions (regex, regress), text encodings (encoding_rs, chardetng) and
//! NFC, behind a C ABI. Handles are pointers passed as u64; 0 is failure. Strings come as (ptr, len) of UTF-8. A result
//! too long for the caller's buffer is kept in the handle's (or thread's) buffer: `gn_result_*` reads it.

// The exports of the shim are kept in this library only if it is referred to.
pub use gasho_wasm_shim as _shim;

mod pty;
mod reap;
mod setup;
mod shim;
mod term;
mod watch;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::sync::Arc;

thread_local! {
    static RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn set_result(v: Vec<u8>) -> u64 {
    let n = v.len() as u64;
    RESULT.with(|r| *r.borrow_mut() = v);
    n
}

/// Copies this thread's last result into `out` (at most `cap` bytes) and returns how many were copied.
///
/// # Safety
/// `out` must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_result_copy(out: *mut u8, cap: usize) -> u64 {
    RESULT.with(|r| {
        let r = r.borrow();
        let n = r.len().min(cap);
        if n > 0 {
            unsafe { std::ptr::copy_nonoverlapping(r.as_ptr(), out, n) };
        }
        n as u64
    })
}

pub(crate) unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(p, n) }
    }
}

pub(crate) unsafe fn text<'a>(p: *const u8, n: usize) -> &'a str {
    std::str::from_utf8(unsafe { bytes(p, n) }).unwrap_or("")
}

// ---- The environment -------------------------------------------------------------------------------------------------

/// The value of an environment variable into the thread's result buffer: its length, or u64::MAX when it is not set.
/// (Blood's std keeps the environment to the main thread, and reading a C string would take `std.Unsafe` everywhere.)
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_getenv(p: *const u8, n: usize) -> u64 {
    use std::os::unix::ffi::OsStringExt;
    let name = unsafe { text(p, n) };
    if name.is_empty() || name.contains(['=', '\0']) {
        return u64::MAX;
    }
    match std::env::var_os(name) {
        Some(v) => set_result(v.into_vec()),
        None => u64::MAX,
    }
}

/// Every variable of the environment as "NAME=value", each ended by a NUL, into the thread's result buffer; the length.
#[unsafe(no_mangle)]
pub extern "C" fn gn_environ() -> u64 {
    use std::os::unix::ffi::OsStringExt;
    let mut all = Vec::new();
    for (name, value) in std::env::vars_os() {
        all.extend(name.into_vec());
        all.push(b'=');
        all.extend(value.into_vec());
        all.push(0);
    }
    set_result(all)
}

/// The type of the entry at `p` (bytes of a path that may not be UTF-8), not following a link: 0 a file, 1 a folder,
/// 2 a link, 3 something else, 255 unreadable.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_lstat_kind(p: *const u8, n: usize) -> u8 {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::OsStr::from_bytes(unsafe { std::slice::from_raw_parts(p, n) });
    match std::fs::symlink_metadata(path).map(|m| m.file_type()) {
        Ok(t) if t.is_file() => 0,
        Ok(t) if t.is_dir() => 1,
        Ok(t) if t.is_symlink() => 2,
        Ok(_) => 3,
        Err(_) => 255,
    }
}

// ---- TLS -------------------------------------------------------------------------------------------------------------

pub struct Tls {
    conn: rustls::ClientConnection,
    error: String,
}

/// A TLS client for `host`, trusting the webpki roots, and `extra` (PEM) when given (tests only).
///
/// # Safety
/// The pointers must be readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_new(host: *const u8, host_len: usize, extra: *const u8, extra_len: usize) -> u64 {
    use rustls_pki_types::pem::PemObject;
    let host = unsafe { text(host, host_len) }.to_string();
    let extra = unsafe { bytes(extra, extra_len) };
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in rustls_pki_types::CertificateDer::pem_slice_iter(extra).flatten() {
        let _ = roots.add(cert);
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = match rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions() {
        Ok(b) => b.with_root_certificates(roots).with_no_client_auth(),
        Err(e) => {
            set_result(e.to_string().into_bytes());
            return 0;
        }
    };
    let name = match rustls_pki_types::ServerName::try_from(host) {
        Ok(n) => n,
        Err(e) => {
            set_result(e.to_string().into_bytes());
            return 0;
        }
    };
    match rustls::ClientConnection::new(Arc::new(config), name) {
        Ok(conn) => Box::into_raw(Box::new(Tls {
            conn,
            error: String::new(),
        })) as u64,
        Err(e) => {
            set_result(e.to_string().into_bytes());
            0
        }
    }
}

/// Gives ciphertext from the socket to the connection. Returns how many bytes were taken, or -1 (gn_tls_error).
///
/// # Safety
/// `h` is a live handle of gn_tls_new; `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_feed(h: u64, p: *const u8, n: usize) -> i64 {
    let t = unsafe { &mut *(h as *mut Tls) };
    let mut src = unsafe { bytes(p, n) };
    let mut taken = 0;
    while !src.is_empty() {
        match t.conn.read_tls(&mut src) {
            Ok(0) => break,
            Ok(k) => taken += k,
            Err(e) => {
                t.error = e.to_string();
                return -1;
            }
        }
        if let Err(e) = t.conn.process_new_packets() {
            t.error = e.to_string();
            return -1;
        }
    }
    taken as i64
}

/// Decrypted bytes: their count, 0 when there is none yet, -2 once the peer closed the connection cleanly, -1 on error.
///
/// # Safety
/// `h` is live; `out` writable for `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_read(h: u64, out: *mut u8, cap: usize) -> i64 {
    let t = unsafe { &mut *(h as *mut Tls) };
    let dst = unsafe { std::slice::from_raw_parts_mut(out, cap) };
    match t.conn.reader().read(dst) {
        Ok(0) => -2,
        Ok(n) => n as i64,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => 0,
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => -2,
        Err(e) => {
            t.error = e.to_string();
            -1
        }
    }
}

/// Queues plaintext to be sent. Returns how many bytes were taken.
///
/// # Safety
/// `h` is live; `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_write(h: u64, p: *const u8, n: usize) -> i64 {
    let t = unsafe { &mut *(h as *mut Tls) };
    match t.conn.writer().write(unsafe { bytes(p, n) }) {
        Ok(k) => k as i64,
        Err(e) => {
            t.error = e.to_string();
            -1
        }
    }
}

/// Ciphertext waiting to be written to the socket; 0 when there is none.
///
/// # Safety
/// `h` is live; `out` writable for `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_take(h: u64, out: *mut u8, cap: usize) -> i64 {
    let t = unsafe { &mut *(h as *mut Tls) };
    let mut dst = unsafe { std::slice::from_raw_parts_mut(out, cap) };
    let mut total = 0;
    while t.conn.wants_write() && !dst.is_empty() {
        match t.conn.write_tls(&mut dst) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) => {
                t.error = e.to_string();
                return -1;
            }
        }
    }
    total as i64
}

/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_handshaking(h: u64) -> u8 {
    u8::from(unsafe { &*(h as *const Tls) }.conn.is_handshaking())
}

/// The last error of this connection, into the thread's result buffer; returns its length.
///
/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_error(h: u64) -> u64 {
    set_result(unsafe { &*(h as *const Tls) }.error.clone().into_bytes())
}

/// # Safety
/// `h` is live and not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_tls_free(h: u64) {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut Tls) });
    }
}

// ---- Regular expressions ---------------------------------------------------------------------------------------------

/// The patterns compiled, so that each is compiled once as the Rust version's `LazyLock` statics are. Patterns made from
/// what comes in are not many; past the cap the cache starts over.
static COMPILED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<regex::Regex>>>> =
    std::sync::LazyLock::new(Default::default);
const COMPILED_MAX: usize = 1024;

/// Compiles a pattern of the regex crate (or takes it from the cache). 0 on a bad pattern (the message is the result).
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_new(p: *const u8, n: usize) -> u64 {
    let pattern = unsafe { text(p, n) };
    let mut cache = COMPILED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let re = match cache.get(pattern) {
        Some(re) => re.clone(),
        None => match regex::Regex::new(pattern) {
            Ok(re) => {
                if cache.len() >= COMPILED_MAX {
                    cache.clear();
                }
                let re = std::sync::Arc::new(re);
                cache.insert(pattern.to_string(), re.clone());
                re
            }
            Err(e) => {
                set_result(e.to_string().into_bytes());
                return 0;
            }
        },
    };
    Box::into_raw(Box::new(re)) as u64
}

/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_free(h: u64) {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut std::sync::Arc<regex::Regex>) });
    }
}

/// The match at or after `start`: the result holds, per group, two little-endian u64 offsets (u64::MAX for a group
/// that did not take part). Returns the number of groups, 0 for no match.
///
/// # Safety
/// `h` is live; `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_captures(h: u64, p: *const u8, n: usize, start: usize) -> u64 {
    let re: &regex::Regex = unsafe { &*(h as *const std::sync::Arc<regex::Regex>) };
    let s = unsafe { text(p, n) };
    if start > s.len() {
        return 0;
    }
    let Some(c) = re.captures_at(s, start) else { return 0 };
    let mut out = Vec::with_capacity(c.len() * 16);
    for g in c.iter() {
        let (a, b) = g.map_or((u64::MAX, u64::MAX), |m| (m.start() as u64, m.end() as u64));
        out.extend_from_slice(&a.to_le_bytes());
        out.extend_from_slice(&b.to_le_bytes());
    }
    let groups = c.len() as u64;
    set_result(out);
    groups
}

/// # Safety
/// `h` is live; `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_is_match(h: u64, p: *const u8, n: usize) -> u8 {
    let re: &regex::Regex = unsafe { &*(h as *const std::sync::Arc<regex::Regex>) };
    u8::from(re.is_match(unsafe { text(p, n) }))
}

/// `replace_all` (when `all`) or `replace`, `$n` expanded as regex does. The result's length is returned.
///
/// # Safety
/// `h` is live; the pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_replace(h: u64, p: *const u8, n: usize, r: *const u8, rn: usize, all: u8) -> u64 {
    let re: &regex::Regex = unsafe { &*(h as *const std::sync::Arc<regex::Regex>) };
    let s = unsafe { text(p, n) };
    let rep = unsafe { text(r, rn) };
    let out = if all != 0 {
        re.replace_all(s, rep)
    } else {
        re.replace(s, rep)
    };
    set_result(out.into_owned().into_bytes())
}

/// `regex::escape`.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_re_escape(p: *const u8, n: usize) -> u64 {
    set_result(regex::escape(unsafe { text(p, n) }).into_bytes())
}

/// Whether the ECMAScript pattern (the schema's `pattern`, matched with the `u` flag) finds a match in the text:
/// 1 or 0; 2 on a bad pattern.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_js_re_test(p: *const u8, n: usize, s: *const u8, sn: usize) -> u8 {
    match regress::Regex::with_flags(unsafe { text(p, n) }, "u") {
        Ok(re) => u8::from(re.find(unsafe { text(s, sn) }).is_some()),
        Err(_) => 2,
    }
}

// ---- Text --------------------------------------------------------------------------------------------------------------

/// Decodes `bytes` as the encoding of `label` (a name of the Encoding Standard), bytes not in it as U+FFFD; a byte order
/// mark is removed as encoding_rs does. Returns the length of the result, or u64::MAX for an unknown label.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_decode(label: *const u8, ln: usize, p: *const u8, n: usize) -> u64 {
    let Some(enc) = encoding_rs::Encoding::for_label(unsafe { bytes(label, ln) }) else {
        return u64::MAX;
    };
    let (out, _, _) = enc.decode(unsafe { bytes(p, n) });
    set_result(out.into_owned().into_bytes())
}

/// Like gn_decode, but without removing a byte order mark and without BOM sniffing.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_decode_plain(label: *const u8, ln: usize, p: *const u8, n: usize) -> u64 {
    let Some(enc) = encoding_rs::Encoding::for_label(unsafe { bytes(label, ln) }) else {
        return u64::MAX;
    };
    let (out, _) = enc.decode_without_bom_handling(unsafe { bytes(p, n) });
    set_result(out.into_owned().into_bytes())
}

/// Encodes UTF-8 text in the encoding of `label`. u64::MAX for an unknown label or a character it cannot write.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_encode(label: *const u8, ln: usize, p: *const u8, n: usize) -> u64 {
    let Some(enc) = encoding_rs::Encoding::for_label(unsafe { bytes(label, ln) }) else {
        return u64::MAX;
    };
    let (out, _, lost) = enc.encode(unsafe { text(p, n) });
    if lost {
        return u64::MAX;
    }
    set_result(out.into_owned())
}

/// chardetng's guess of the encoding of the bytes (the name is the result); `iso2022jp` and `utf8` as its options.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_detect(p: *const u8, n: usize, iso2022jp: u8, utf8: u8) -> u64 {
    use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
    let mut d = EncodingDetector::new(if iso2022jp != 0 {
        Iso2022JpDetection::Allow
    } else {
        Iso2022JpDetection::Deny
    });
    d.feed(unsafe { bytes(p, n) }, true);
    let enc = d.guess(
        None,
        if utf8 != 0 {
            Utf8Detection::Allow
        } else {
            Utf8Detection::Deny
        },
    );
    set_result(enc.name().as_bytes().to_vec())
}

/// chardetng's guess for a page of the top-level domain `tld` (`jp`): ISO-2022-JP and UTF-8 denied, as files.rs has
/// it; the name of the encoding is the result.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_detect_tld(p: *const u8, n: usize, tld: *const u8, tn: usize) -> u64 {
    use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
    let mut d = EncodingDetector::new(Iso2022JpDetection::Deny);
    d.feed(unsafe { bytes(p, n) }, true);
    let enc = d.guess(Some(unsafe { bytes(tld, tn) }), Utf8Detection::Deny);
    set_result(enc.name().as_bytes().to_vec())
}

/// Like gn_decode_plain, but the result starts with '1' when something was not in the encoding (read as U+FFFD), '0'
/// otherwise.
///
/// # Safety
/// The pointers readable for their lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_decode_checked(label: *const u8, ln: usize, p: *const u8, n: usize) -> u64 {
    let Some(enc) = encoding_rs::Encoding::for_label(unsafe { bytes(label, ln) }) else {
        return u64::MAX;
    };
    let (out, broken) = enc.decode_without_bom_handling(unsafe { bytes(p, n) });
    let mut all = vec![if broken { b'1' } else { b'0' }];
    all.extend_from_slice(out.as_bytes());
    set_result(all)
}

/// The first character of `char::to_lowercase`.
#[unsafe(no_mangle)]
pub extern "C" fn gn_char_lower(c: u32) -> u32 {
    char::from_u32(c).map_or(c, |c| c.to_lowercase().next().unwrap_or(c) as u32)
}

/// 0 for what is not alphabetic, 1 for alphabetic, 2 for alphabetic and upper case.
#[unsafe(no_mangle)]
pub extern "C" fn gn_char_case(c: u32) -> i32 {
    match char::from_u32(c) {
        Some(c) if c.is_alphabetic() => 1 + i32::from(c.is_uppercase()),
        _ => 0,
    }
}

/// The text in Unicode normalization form C.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_nfc(p: *const u8, n: usize) -> u64 {
    use unicode_normalization::UnicodeNormalization;
    set_result(unsafe { text(p, n) }.nfc().collect::<String>().into_bytes())
}

/// When a file was made (ms since the epoch), its link not followed; -1 where that cannot be read.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_birth_ms(p: *const u8, n: usize) -> i64 {
    std::fs::symlink_metadata(unsafe { text(p, n) })
        .and_then(|m| m.created())
        .ok()
        .map_or(-1, |t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64)
        })
}

/// The process on the other end of the connected Unix socket `fd` (SO_PEERCRED), or -1.
///
/// # Safety
/// `fd` is an open descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_peer_pid(fd: i32) -> i64 {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if r == 0 && cred.pid > 0 {
        i64::from(cred.pid)
    } else {
        -1
    }
}

/// What tells the file at a path from one made there later: "inode-seconds.nanoseconds" of its modification, as the
/// result; 0 when it cannot be read.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_file_mark(p: *const u8, n: usize) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mark = std::fs::metadata(unsafe { text(p, n) })
        .map(|m| format!("{}-{}.{:09}", m.ino(), m.mtime(), m.mtime_nsec()))
        .unwrap_or_default();
    set_result(mark.into_bytes())
}
