// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Chromium that draws the pages: one the working server has (Chrome, Chromium or Edge), else one that gasho-daemon
// downloaded, which it does only when the person asks for it. The downloaded one is chrome-headless-shell of Chrome for
// Testing, of one version named here with its size and SHA-256: nothing is unpacked before both match, and it is put in
// place whole, by a rename.
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::release::{Asset, download_telling};

/// Names the program to use, before every other.
pub const BIN_ENV: &str = "GASHO_BROWSER_BIN";

/// The version of Chrome for Testing that is downloaded.
const VERSION: &str = "159.0.8154.112";
const DOWNLOADS: &str = "https://storage.googleapis.com/chrome-for-testing-public";
const PROGRAM: &str = "chrome-headless-shell";

/// What to download, and where it is put.
#[derive(Clone, Debug)]
pub struct Download {
    pub url: String,
    pub asset: Asset,
    /// The folder's name: the version.
    pub version: String,
}

/// The download for this machine; None where Chrome for Testing has none that gasho-daemon knows.
pub fn for_this_machine() -> Option<Download> {
    let (platform, sha256, size) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => (
            "linux64",
            "698e182d4e1144476a76e1453057a7cd8b4a5532270ff8813942df620b02a802",
            131_970_436,
        ),
        ("macos", "aarch64") => (
            "mac-arm64",
            "8f64b835cbc04ab0a6f6cf014fcf5b1acd97bc386045e96d5e3d8fddc9714a54",
            105_866_992,
        ),
        _ => return None,
    };
    let file = format!("{PROGRAM}-{platform}.zip");
    Some(Download {
        url: format!("{DOWNLOADS}/{VERSION}/{platform}/{file}"),
        asset: Asset {
            file,
            sha256: sha256.into(),
            size,
        },
        version: VERSION.into(),
    })
}

fn is_program(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Chrome, Chromium or Edge as this machine has it. `path` is PATH. The programs themselves come before their wrappers
/// in PATH, which add processes of their own that hold the pipes. One from a snap is left out: it may not read the
/// state folder nor take the pipes.
fn installed(path: &str, home: &Path) -> Option<PathBuf> {
    let fixed: &[&str] = if cfg!(target_os = "macos") {
        &[
            "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "Applications/Chromium.app/Contents/MacOS/Chromium",
            "Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ]
    } else {
        &[
            "opt/google/chrome/chrome",
            "usr/lib/chromium/chromium",
            "usr/lib64/chromium-browser/chromium-browser",
            "opt/microsoft/msedge/msedge",
        ]
    };
    let mut candidates: Vec<PathBuf> = fixed.iter().map(|p| Path::new("/").join(p)).collect();
    if cfg!(target_os = "macos") {
        candidates.extend(fixed.iter().map(|p| home.join(p)));
    }
    for name in [
        "google-chrome-stable",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge-stable",
        "microsoft-edge",
    ] {
        candidates.extend(
            path.split(':')
                .filter(|d| d.starts_with('/'))
                .map(|d| Path::new(d).join(name)),
        );
    }
    let of_a_snap = |p: &Path| {
        let snap = |p: &Path| p.components().any(|c| c == Component::Normal("snap".as_ref()));
        snap(p)
            || std::fs::canonicalize(p).is_ok_and(|p| snap(&p))
            // Ubuntu's /usr/bin/chromium-browser is a script that runs the snap.
            || std::fs::metadata(p).is_ok_and(|m| m.len() < 64 * 1024)
                && std::fs::read_to_string(p).is_ok_and(|s| s.contains("/snap/bin/"))
    };
    candidates.into_iter().find(|p| is_program(p) && !of_a_snap(p))
}

/// The program to draw with. `dir` is where the downloaded one is put.
pub fn find(dir: &Path) -> Option<PathBuf> {
    if let Some(named) = std::env::var_os(BIN_ENV).filter(|b| !b.is_empty()) {
        return Some(PathBuf::from(named));
    }
    installed(&std::env::var("PATH").unwrap_or_default(), &crate::util::home_dir())
        .or_else(|| downloaded(dir, &for_this_machine()?))
}

/// Whether this machine keeps a program that no package put there from the namespaces that Chromium's sandbox is made of:
/// Ubuntu does from 23.10 on, unless an AppArmor profile names the program, as a package's does. A downloaded one would
/// not start, so it is not downloaded. `proc` is /proc.
pub fn bars_sandbox(proc: &Path) -> bool {
    let is =
        |name: &str, value: &str| std::fs::read_to_string(proc.join("sys").join(name)).is_ok_and(|v| v.trim() == value);
    is("kernel/apparmor_restrict_unprivileged_userns", "1")
        || is("kernel/unprivileged_userns_clone", "0")
        || is("user/max_user_namespaces", "0")
}

/// The downloaded program of `d`, once it is in place.
pub(super) fn downloaded(dir: &Path, d: &Download) -> Option<PathBuf> {
    Some(dir.join(&d.version).join(PROGRAM)).filter(|p| is_program(p))
}

/// Downloads `d` into `dir`, and removes the versions before it. Blocks. What does not match its size and SHA-256 is
/// removed, unpacked by nobody. `told` hears how many bytes have come.
pub fn fetch(dir: &Path, d: &Download, told: &mut dyn FnMut(u64)) -> Result<PathBuf, String> {
    if let Some(p) = downloaded(dir, d) {
        return Ok(p);
    }
    let io = |e: std::io::Error| format!("Chromium を置けませんでした：{e}");
    std::fs::create_dir_all(dir).map_err(io)?;
    // A name of its own, removed with all it holds whatever happens.
    let tmp = dir.join(format!(".download-{}", super::unique()));
    std::fs::create_dir(&tmp).map_err(io)?;
    let done = (|| {
        let zip = tmp.join("chromium.zip");
        // Its words are of a release, whose hashes are in a manifest.json; these are in this file.
        download_telling(&d.url, &d.asset, &zip, told).map_err(|e| e.replace("manifest.json ", "決めてある値"))?;
        let into = tmp.join("chromium");
        unzip(&zip, &into).map_err(|e| format!("Chromium を展開できませんでした：{e}"))?;
        if !is_program(&into.join(PROGRAM)) {
            return Err(format!("取ってきた Chromium に {PROGRAM} がありません。"));
        }
        let to = dir.join(&d.version);
        // What is there has no program that runs (downloaded, above).
        let _ = std::fs::remove_dir_all(&to);
        std::fs::rename(&into, &to).map_err(io)?;
        Ok(to.join(PROGRAM))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    if done.is_ok() {
        for old in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if old.file_name() != d.version.as_str() {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
    }
    done
}

/// Unpacks `zip` into `into` (made here), without the one folder everything in it is in. For the archives named above,
/// whose bytes were checked: files stored or deflated, no links, no zip64, no encryption; anything else is refused.
fn unzip(zip: &Path, into: &Path) -> Result<(), String> {
    let bad = |what: &str| format!("zip の形が正しくありません（{what}）");
    let io = |e: std::io::Error| e.to_string();
    let mut f = std::fs::File::open(zip).map_err(io)?;
    let len = f.metadata().map_err(io)?.len();
    // The end record: 22 bytes and a comment of at most 64 KiB.
    let tail_len = len.min(22 + 65_535);
    f.seek(SeekFrom::Start(len - tail_len)).map_err(io)?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail).map_err(io)?;
    let end = tail
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .and_then(|at| tail.get(at..at + 22))
        .ok_or_else(|| bad("終わりの記録"))?;
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let (count, size, start) = (u16_at(end, 10), u32_at(end, 12), u32_at(end, 16));
    if u64::from(start) + u64::from(size) > len {
        return Err(bad("一覧の場所"));
    }
    f.seek(SeekFrom::Start(start.into())).map_err(io)?;
    let mut list = vec![0; size as usize];
    f.read_exact(&mut list).map_err(io)?;
    std::fs::create_dir(into).map_err(io)?;
    let mut at = 0;
    for _ in 0..count {
        let h = list
            .get(at..at + 46)
            .filter(|h| h.starts_with(b"PK\x01\x02"))
            .ok_or_else(|| bad("一覧"))?;
        let (flags, method) = (u16_at(h, 8), u16_at(h, 10));
        let (packed, unpacked) = (u32_at(h, 20), u32_at(h, 24));
        let (name_len, extra, comment) = (u16_at(h, 28), u16_at(h, 30), u16_at(h, 32));
        let mode = u32_at(h, 38) >> 16;
        let local = u32_at(h, 42);
        let name = list
            .get(at + 46..at + 46 + usize::from(name_len))
            .and_then(|n| std::str::from_utf8(n).ok())
            .ok_or_else(|| bad("名前"))?;
        at += 46 + usize::from(name_len) + usize::from(extra) + usize::from(comment);
        let plain = Path::new(name).components().all(|c| matches!(c, Component::Normal(_)));
        if !plain || name.contains('\\') {
            return Err(bad("名前"));
        }
        // Without the archive's one folder.
        let Some((_, inner)) = name.split_once('/') else {
            return Err(bad("フォルダー"));
        };
        let to = into.join(inner);
        if name.ends_with('/') {
            std::fs::create_dir_all(&to).map_err(io)?;
            continue;
        }
        let kind = mode & 0o170_000;
        if flags & 1 != 0 || !matches!(method, 0 | 8) || !matches!(kind, 0 | 0o100_000) {
            return Err(bad("種類"));
        }
        let mut lh = [0; 30];
        f.seek(SeekFrom::Start(local.into())).map_err(io)?;
        f.read_exact(&mut lh).map_err(io)?;
        if !lh.starts_with(b"PK\x03\x04") {
            return Err(bad("ファイルの頭"));
        }
        let skip = i64::from(u16_at(&lh, 26)) + i64::from(u16_at(&lh, 28));
        f.seek(SeekFrom::Current(skip)).map_err(io)?;
        std::fs::create_dir_all(to.parent().unwrap_or(into)).map_err(io)?;
        let mut out = std::fs::File::create_new(&to).map_err(io)?;
        let packed = std::io::BufReader::new((&mut f).take(packed.into()));
        // One byte more than it says would be seen.
        let most = u64::from(unpacked) + 1;
        let wrote = if method == 0 {
            std::io::copy(&mut packed.take(most), &mut out)
        } else {
            std::io::copy(&mut flate2::read::DeflateDecoder::new(packed).take(most), &mut out)
        }
        .map_err(io)?;
        if wrote != u64::from(unpacked) {
            return Err(bad("大きさ"));
        }
        out.flush().map_err(io)?;
        let exec = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
        out.set_permissions(std::fs::Permissions::from_mode(exec)).map_err(io)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
