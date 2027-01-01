// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Glue for the installing and updating of gasho-daemon: what the Rust version does with the sha2, tar and flate2
//! crates and std's CommandExt. No logic of Gasho here.

use std::io::Read;
use std::os::unix::process::CommandExt;

use sha2::{Digest, Sha256};

use crate::{set_result, text};

/// `process.platform`-`process.arch` as Node.js names them, into the thread's result buffer.
#[unsafe(no_mangle)]
pub extern "C" fn gn_machine() -> u64 {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    set_result(format!("{platform}-{arch}").into_bytes())
}

/// The SHA-256 of a file, into the result buffer: "+<hex>", or "-<why>".
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_sha256_file(p: *const u8, n: usize) -> u64 {
    let path = unsafe { text(p, n) };
    let run = || -> std::io::Result<String> {
        let mut file = std::fs::File::open(path)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    };
    match run() {
        Ok(hex) => set_result(format!("+{hex}").into_bytes()),
        Err(e) => set_result(format!("-{e}").into_bytes()),
    }
}

/// Unpacks the gzipped tarball at `p` into the folder at `q`, as the Rust version does (set_overwrite(false); the tar
/// crate refuses entries that would land outside). 0, or the length of why not in the result buffer.
///
/// # Safety
/// `p` readable for `n`, `q` for `m`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_untar_gz(p: *const u8, n: usize, q: *const u8, m: usize) -> u64 {
    let tarball = unsafe { text(p, n) };
    let into = unsafe { text(q, m) };
    let file = match std::fs::File::open(tarball) {
        Ok(f) => f,
        Err(e) => return set_result(format!("o{e}").into_bytes()),
    };
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(std::io::BufReader::new(file)));
    archive.set_overwrite(false);
    match archive.unpack(into) {
        Ok(()) => 0,
        Err(e) => set_result(format!("u{e}").into_bytes()),
    }
}

/// Replaces this process with the program and arguments of `p` (NUL-separated). Returns only when it could not: the
/// length of why, in the result buffer.
///
/// # Safety
/// `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_exec(p: *const u8, n: usize) -> u64 {
    let spec = unsafe { text(p, n) };
    let mut words = spec.split('\0');
    let program = words.next().unwrap_or("");
    let e = std::process::Command::new(program).args(words).args(std::env::args_os().skip(1)).exec();
    set_result(e.to_string().into_bytes())
}
