// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of a session's folder, for the Gasho screen (files.ts): the entries of a folder in it, a file's text (or
// an image's data), and a text file written back or made. Paths come from the session's folder ("src/app.ts") and
// must stay in it once symbolic links are followed: a link that points outside the folder is listed, but neither read
// nor written.
use std::cmp::Ordering;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use base64::Engine;
use gasho_protocol::{
    DirEntry, DirEntryKind, DirListing, FileContent, FileContentImage, FileContentOtherImage, FileStamp, Int,
};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::js;
use crate::media::extname;
use crate::util::{is_inside, js_len};

/// Text larger than this is neither sent nor written.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Images up to this size are sent, to be shown.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// The entries of one folder that are sent at most.
pub const MAX_ENTRIES: usize = 2000;
const MAX_PATH: usize = 4096;
/// The longest name of a file, in bytes, as file systems count them.
const MAX_NAME_BYTES: usize = 255;
/// Not listed: Git's own data.
const HIDDEN: [&str; 1] = [".git"];
/// How much of a file is looked at for a NUL byte, which text files do not hold (as Git does).
const SNIFF_BYTES: usize = 8000;

/// Images shown as pictures, by their extension. SVG is text, and is opened as text.
fn image_type(rel: &str) -> Option<&'static str> {
    Some(match extname(rel).to_lowercase().as_str() {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".avif" => "image/avif",
        ".bmp" => "image/bmp",
        ".ico" => "image/x-icon",
        _ => return None,
    })
}

/// Images that not every screen draws (Chromium draws neither), by their extension: FileContent's `other_image`.
fn other_image_type(rel: &str) -> Option<&'static str> {
    Some(match extname(rel).to_lowercase().as_str() {
        ".tif" | ".tiff" => "image/tiff",
        ".heic" => "image/heic",
        ".heif" => "image/heif",
        _ => return None,
    })
}

/// Why something could not be done, for the person who asked. `conflict`: see write_file_at.
#[derive(Debug, PartialEq)]
pub struct Failed {
    pub error: String,
    pub conflict: bool,
}

fn fail(error: impl Into<String>) -> Failed {
    Failed {
        error: error.into(),
        conflict: false,
    }
}

/// The errno of an error of the file system.
pub fn code_of(e: &std::io::Error) -> Option<i32> {
    e.raw_os_error()
}

/// `Math.round(stats.mtimeMs)`.
pub fn mtime_ms(m: &Metadata) -> i64 {
    let Ok(t) = m.modified() else { return 0 };
    let ms = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as f64 * 1000.0 + f64::from(d.subsec_nanos()) / 1e6,
        Err(e) => {
            let d = e.duration();
            -(d.as_secs() as f64 * 1000.0 + f64::from(d.subsec_nanos()) / 1e6)
        }
    };
    // Math.round rounds halves up.
    (ms + 0.5).floor() as i64
}

/// Why `rel` cannot name something inside a session's folder, or None. "" is the folder itself.
pub fn rel_path_problem(rel: &str) -> Option<&'static str> {
    if js_len(rel) > MAX_PATH || rel.contains('\0') {
        return Some("パスの指定が正しくありません。");
    }
    if rel.is_empty() {
        return None;
    }
    if rel.starts_with('/') || rel.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Some("セッションのフォルダーの中のパスを指定してください。");
    }
    None
}

/// Why `name` cannot be the name of a new file, or None.
pub fn file_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("ファイルの名前を入れてください。");
    }
    if name != js::trim(name) {
        return Some("ファイルの名前の前後に空白は使えません。");
    }
    if name == "." || name == ".." || name.contains('/') {
        return Some("この名前は使えません。");
    }
    if name.chars().any(char::is_control) {
        return Some("ファイルの名前に改行や制御文字は使えません。");
    }
    if name.len() > MAX_NAME_BYTES {
        return Some("ファイルの名前が長すぎます。");
    }
    None
}

/// The name of the path as `rel || "."`.
fn shown(rel: &str) -> &str {
    if rel.is_empty() { "." } else { rel }
}

/// Why `rel` could not be reached, in words.
fn access_error(e: &std::io::Error, rel: &str) -> String {
    match code_of(e) {
        Some(libc::ENOENT | libc::ENOTDIR) => format!("見つかりません：{}", shown(rel)),
        Some(libc::EACCES | libc::EPERM) => format!("読む権限がありません：{}", shown(rel)),
        Some(libc::ELOOP) => format!("リンクがループしています：{rel}"),
        _ => format!("読めませんでした：{e}"),
    }
}

/// Why a file could not be written, in words.
fn write_error(e: &std::io::Error, rel: &str) -> String {
    match code_of(e) {
        Some(libc::EACCES | libc::EPERM) => format!("書き込む権限がありません：{rel}"),
        Some(libc::EROFS) => format!("読み取り専用のファイルシステムです：{rel}"),
        Some(libc::ENOSPC | libc::EDQUOT) => "ディスクの空きが足りません。".into(),
        Some(libc::EISDIR) => format!("フォルダーです：{rel}"),
        _ => format!("保存できませんでした：{e}"),
    }
}

/// Where `rel` really is inside the session's folder `root`, with symbolic links followed (`real`), and the
/// session's folder itself (`base`). Something that is not there, or that is outside the folder, is an error.
async fn locate(root: &Path, rel: &str) -> Result<(PathBuf, PathBuf), Failed> {
    if let Some(problem) = rel_path_problem(rel) {
        return Err(fail(problem));
    }
    let base = tokio::fs::canonicalize(root)
        .await
        .map_err(|_| fail(format!("セッションのフォルダーがありません：{}", root.display())))?;
    let mut target = base.clone();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        target.push(part);
    }
    let real = tokio::fs::canonicalize(&target)
        .await
        .map_err(|e| fail(access_error(&e, rel)))?;
    if !is_inside(&real, &base) {
        return Err(fail("セッションのフォルダーの外を指すリンクは開けません。"));
    }
    Ok((real, base))
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The first `max` bytes of a file (all of it, when it is smaller).
async fn read_up_to(file: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let fh = tokio::fs::File::open(file).await?;
    let mut buf = Vec::new();
    fh.take(max as u64).read_to_end(&mut buf).await?;
    Ok(buf)
}

/// The text of a UTF-8 file, its byte order mark kept; None for a binary file or one in another encoding.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    if bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
        return None;
    }
    String::from_utf8(bytes.to_vec()).ok()
}

// ---- names in the order of `localeCompare(b, "en", { numeric: true })` ----

/// A unit of a name as the collation compares it first: its group (blanks, punctuation and symbols, digits, letters,
/// other scripts), then a run of digits by its value (how many digits it has without its leading zeros, then those
/// digits), or a character by its place in its group.
type Unit = (u8, usize, u32, String);

fn char_unit(group: u8, key: u32) -> Unit {
    (group, 0, key, String::new())
}

/// The ASCII punctuation and symbols in the order of the Unicode collation (CLDR root), before the digits.
const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
const DIGITS: u8 = 3;

fn units(s: &str) -> Vec<Unit> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut run = String::from(c);
            while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                run.push(*d);
                chars.next();
            }
            let value = run.trim_start_matches('0').to_string();
            out.push((DIGITS, value.len(), 0, value));
            continue;
        }
        if c.is_control() {
            // Ignored by the collation.
            continue;
        }
        let unit = if js::is_space(c) {
            char_unit(0, c as u32)
        } else if let Some(i) = PUNCTUATION.find(c) {
            char_unit(1, i as u32)
        } else if c.is_ascii_alphabetic() {
            char_unit(4, c.to_ascii_lowercase() as u32)
        } else if c.is_ascii() {
            char_unit(2, c as u32)
        } else {
            // Other scripts after the Latin letters, by their lower case.
            char_unit(5, c.to_lowercase().next().unwrap_or(c) as u32)
        };
        out.push(unit);
    }
    out
}

/// `a.localeCompare(b, "en", { numeric: true })`: by the letters and the values of numbers first, then lower case
/// before upper case. Letters outside ASCII are only near what the collation does.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    units(a).cmp(&units(b)).then_with(|| {
        let case = |s: &str| -> Vec<bool> {
            s.chars()
                .filter(|c| c.is_alphabetic())
                .map(char::is_uppercase)
                .collect()
        };
        case(a).cmp(&case(b))
    })
}

/// Folders first, then by name (numbers in names by their value: "2" before "10").
fn by_kind_then_name(a: (&str, bool), b: (&str, bool)) -> Ordering {
    b.1.cmp(&a.1).then_with(|| locale_compare(a.0, b.0)).then_with(|| {
        // JavaScript compares strings by their UTF-16 code units.
        a.0.encode_utf16().cmp(b.0.encode_utf16())
    })
}

fn entry(name: &str, kind: DirEntryKind) -> DirEntry {
    DirEntry {
        kind,
        link: None,
        mtime: None,
        name: name.into(),
        outside: None,
        size: None,
    }
}

/// An entry of a folder: what it is, or for a link, what it points to (and whether that is outside `base`).
async fn describe(dir: &Path, name: &str, ft: std::fs::FileType, base: &Path) -> DirEntry {
    let full = dir.join(name);
    if ft.is_symlink() {
        let target = async {
            let real = tokio::fs::canonicalize(&full).await?;
            let st = tokio::fs::metadata(&real).await?;
            Ok::<_, std::io::Error>((real, st))
        };
        return match target.await {
            Ok((real, st)) => {
                let kind = if st.is_dir() {
                    DirEntryKind::Dir
                } else if st.is_file() {
                    DirEntryKind::File
                } else {
                    DirEntryKind::Other
                };
                let file = kind == DirEntryKind::File;
                // What is outside the folder is not looked into: only whether it is a folder or a file.
                if !is_inside(&real, base) {
                    return DirEntry {
                        link: Some(true),
                        outside: Some(true),
                        ..entry(name, kind)
                    };
                }
                DirEntry {
                    link: Some(true),
                    size: file.then_some(Int(st.len() as i64)),
                    mtime: file.then(|| Int(mtime_ms(&st))),
                    ..entry(name, kind)
                }
            }
            // A broken link, or one that loops.
            Err(_) => DirEntry {
                link: Some(true),
                ..entry(name, DirEntryKind::Other)
            },
        };
    }
    if ft.is_dir() {
        return entry(name, DirEntryKind::Dir);
    }
    if ft.is_file() {
        let st = tokio::fs::metadata(&full).await.ok();
        return DirEntry {
            size: st.as_ref().map(|s| Int(s.len() as i64)),
            mtime: st.as_ref().map(|s| Int(mtime_ms(s))),
            ..entry(name, DirEntryKind::File)
        };
    }
    entry(name, DirEntryKind::Other)
}

/// The entries of the folder `rel` inside the session's folder `root` (see DirListing).
pub async fn list_dir(root: &Path, rel: &str) -> Result<DirListing, Failed> {
    let (real, base) = locate(root, rel).await?;
    let mut rd = match tokio::fs::read_dir(&real).await {
        Ok(rd) => rd,
        Err(e) if code_of(&e) == Some(libc::ENOTDIR) => return Err(fail(format!("フォルダーではありません：{rel}"))),
        Err(e) => return Err(fail(access_error(&e, rel))),
    };
    let mut found = Vec::new();
    loop {
        match rd.next_entry().await {
            Ok(Some(d)) => {
                let name = d.file_name().to_string_lossy().into_owned();
                if HIDDEN.contains(&name.as_str()) {
                    continue;
                }
                let Ok(ft) = d.file_type().await else { continue };
                found.push((name, ft));
            }
            Ok(None) => break,
            Err(e) => return Err(fail(access_error(&e, rel))),
        }
    }
    // A huge folder is cut before anything in it is looked at; a link sorts as a file until it is.
    found.sort_by(|a, b| by_kind_then_name((&a.0, a.1.is_dir()), (&b.0, b.1.is_dir())));
    let truncated = found.len() > MAX_ENTRIES;
    let mut entries = Vec::new();
    for (name, ft) in found.into_iter().take(MAX_ENTRIES) {
        entries.push(describe(&real, &name, ft, &base).await);
    }
    entries.sort_by(|a, b| {
        by_kind_then_name(
            (&a.name, a.kind == DirEntryKind::Dir),
            (&b.name, b.kind == DirEntryKind::Dir),
        )
    });
    Ok(DirListing {
        path: rel.into(),
        entries,
        truncated,
    })
}

/// Whether this process may write `file` (`fs.access(file, W_OK)`).
fn writable(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: access(2) reads the NUL-terminated path, which lives until it returns.
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// The file `rel` inside the session's folder `root` (see FileContent).
pub async fn read_file_at(root: &Path, rel: &str) -> Result<FileContent, Failed> {
    if rel.is_empty() {
        return Err(fail("ファイルを指定してください。"));
    }
    let (real, _) = locate(root, rel).await?;
    let st = tokio::fs::metadata(&real)
        .await
        .map_err(|e| fail(access_error(&e, rel)))?;
    if st.is_dir() {
        return Err(fail(format!("フォルダーです：{rel}")));
    }
    // A FIFO or a device would block, or never end.
    if !st.is_file() {
        return Err(fail(format!("ふつうのファイルではないので、開けません：{rel}")));
    }
    let mime = image_type(rel);
    let other_mime = other_image_type(rel);
    let limit = if mime.or(other_mime).is_some() {
        MAX_IMAGE_BYTES
    } else {
        MAX_TEXT_BYTES
    };
    let mut known = FileContent {
        binary: None,
        hash: None,
        image: None,
        mtime: Int(mtime_ms(&st)),
        other_image: None,
        path: rel.into(),
        size: Int(st.len() as i64),
        text: None,
        too_large: None,
        writable: writable(&real),
    };
    if st.len() as usize > limit {
        known.too_large = Some(true);
        return Ok(known);
    }
    // One byte more than allowed tells a file that grew meanwhile.
    let bytes = read_up_to(&real, limit + 1)
        .await
        .map_err(|e| fail(access_error(&e, rel)))?;
    known.size = Int(bytes.len() as i64);
    if bytes.len() > limit {
        known.too_large = Some(true);
        return Ok(known);
    }
    known.hash = Some(sha256(&bytes));
    let data = || base64::engine::general_purpose::STANDARD.encode(&bytes);
    if let Some(mime) = mime {
        known.image = Some(FileContentImage {
            mime: mime.into(),
            data: data(),
        });
        return Ok(known);
    }
    if let Some(mime) = other_mime {
        known.other_image = Some(FileContentOtherImage {
            mime: mime.into(),
            data: data(),
        });
        // The rest is said as of any file, for a screen that does not know `other_image`.
        if bytes.len() > MAX_TEXT_BYTES {
            known.too_large = Some(true);
            return Ok(known);
        }
    }
    match decode_text(&bytes) {
        Some(text) => known.text = Some(text),
        None => known.binary = Some(true),
    }
    Ok(known)
}

/// Writes `content` as UTF-8 to the file `rel` inside the session's folder `root`. With `base_hash`, only while the
/// file still holds what had that hash: otherwise it changed since it was read (Claude may have edited it), nothing is
/// written, and `conflict` says so. With `create`, makes a new file in a folder that is there, and never overwrites.
/// An existing file is written in place, so it keeps its permissions (and stays the file its links point to).
pub async fn write_file_at(
    root: &Path,
    rel: &str,
    content: &str,
    base_hash: Option<&str>,
    create: bool,
) -> Result<FileStamp, Failed> {
    if rel.is_empty() {
        return Err(fail("ファイルを指定してください。"));
    }
    if let Some(problem) = rel_path_problem(rel) {
        return Err(fail(problem));
    }
    let bytes = content.as_bytes();
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(fail(format!(
            "{}MB より大きいファイルは保存できません。",
            MAX_TEXT_BYTES / 1024 / 1024
        )));
    }
    let target = if create {
        let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
        if let Some(problem) = file_name_problem(name) {
            return Err(fail(problem));
        }
        let (real, _) = locate(root, parent).await?;
        let target = real.join(name);
        // create_new (O_EXCL): fails on anything already there, a link included (even a broken one).
        let made = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .await?;
            f.write_all(bytes).await?;
            f.flush().await
        };
        if let Err(e) = made.await {
            return Err(fail(match code_of(&e) {
                _ if e.kind() == ErrorKind::AlreadyExists => {
                    format!("同じ名前のファイルかフォルダーが、すでにあります：{rel}")
                }
                Some(libc::ENOTDIR) => format!("フォルダーではありません：{parent}"),
                _ => write_error(&e, rel),
            }));
        }
        target
    } else {
        let (target, _) = locate(root, rel).await?;
        let Ok(st) = tokio::fs::metadata(&target).await else {
            return Err(fail(format!("見つかりません：{rel}")));
        };
        if st.is_dir() {
            return Err(fail(format!("フォルダーです：{rel}")));
        }
        if !st.is_file() {
            return Err(fail(format!("ふつうのファイルではないので、保存できません：{rel}")));
        }
        if let Some(base_hash) = base_hash {
            let now = read_up_to(&target, MAX_TEXT_BYTES + 1)
                .await
                .map_err(|e| fail(access_error(&e, rel)))?;
            if sha256(&now) != base_hash {
                return Err(Failed {
                    error: "このファイルは、開いたあとで変更されています。".into(),
                    conflict: true,
                });
            }
        }
        tokio::fs::write(&target, bytes)
            .await
            .map_err(|e| fail(write_error(&e, rel)))?;
        target
    };
    let mtime = match tokio::fs::metadata(&target).await {
        Ok(st) => mtime_ms(&st),
        Err(_) => crate::util::now_ms(),
    };
    Ok(FileStamp {
        hash: sha256(bytes),
        size: Int(bytes.len() as i64),
        mtime: Int(mtime),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(l: &DirListing) -> Vec<String> {
        l.entries.iter().map(|e| e.name.clone()).collect()
    }

    #[test]
    fn names_in_the_order_of_locale_compare() {
        let mut v = vec![
            "b", "B", "a10", "a2", "_x", "-y", ".z", "Z", "a", "1", "10", "2", "a.b", "a-b", "ab",
        ];
        v.sort_by(|a, b| by_kind_then_name((a, false), (b, false)));
        assert_eq!(
            v,
            [
                "_x", "-y", ".z", "1", "2", "10", "a", "a-b", "a.b", "a2", "a10", "ab", "b", "B", "Z"
            ]
        );
    }

    #[test]
    fn paths_and_names() {
        assert_eq!(rel_path_problem(""), None);
        assert_eq!(rel_path_problem("src/a.ts"), None);
        for bad in ["/etc", "a/../b", "a//b", "./a", "a/"] {
            assert_eq!(
                rel_path_problem(bad),
                Some("セッションのフォルダーの中のパスを指定してください。"),
                "{bad}"
            );
        }
        assert_eq!(rel_path_problem("a\0b"), Some("パスの指定が正しくありません。"));
        assert_eq!(
            file_name_problem(" a"),
            Some("ファイルの名前の前後に空白は使えません。")
        );
        assert_eq!(
            file_name_problem("a\nb"),
            Some("ファイルの名前に改行や制御文字は使えません。")
        );
        assert_eq!(
            file_name_problem(&"あ".repeat(86)),
            Some("ファイルの名前が長すぎます。")
        );
        assert_eq!(file_name_problem("a.txt"), None);
        assert_eq!(decode_text(b"\xef\xbb\xbfhi").as_deref(), Some("\u{feff}hi"));
        assert_eq!(decode_text(b"a\0b"), None);
        assert_eq!(decode_text(b"\xff"), None);
    }

    #[tokio::test]
    async fn images_are_sent_with_their_type() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, mime) in [
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.JPEG", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("a.avif", "image/avif"),
            ("a.bmp", "image/bmp"),
            ("a.ico", "image/x-icon"),
        ] {
            std::fs::write(tmp.path().join(name), b"a\0b").unwrap();
            let f = read_file_at(tmp.path(), name).await.unwrap();
            let image = f.image.unwrap();
            assert_eq!((image.mime.as_str(), image.data.as_str()), (mime, "YQBi"), "{name}");
            assert_eq!((f.other_image, f.binary), (None, None), "{name}");
        }
    }

    // A screen that does not know `otherImage` goes on saying what it said of the file, that it is not text, or is too
    // large for one: Chromium draws neither.
    #[tokio::test]
    async fn a_tiff_or_a_heic_is_sent_apart_from_the_images_every_screen_draws() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, mime) in [
            ("a.tif", "image/tiff"),
            ("a.tiff", "image/tiff"),
            ("a.heic", "image/heic"),
            ("a.heif", "image/heif"),
            ("B.TIF", "image/tiff"),
            ("B.TIFF", "image/tiff"),
            ("B.HEIC", "image/heic"),
            ("B.HEIF", "image/heif"),
        ] {
            std::fs::write(tmp.path().join(name), b"a\0b").unwrap();
            let f = read_file_at(tmp.path(), name).await.unwrap();
            let image = f.other_image.unwrap();
            assert_eq!((image.mime.as_str(), image.data.as_str()), (mime, "YQBi"), "{name}");
            assert_eq!((f.image, f.binary, f.too_large), (None, Some(true), None), "{name}");
        }
        for (name, size) in [("most.tiff", MAX_IMAGE_BYTES), ("more.tiff", MAX_IMAGE_BYTES + 1)] {
            std::fs::write(tmp.path().join(name), vec![0; size]).unwrap();
        }
        std::fs::write(tmp.path().join("text.tiff"), "text").unwrap();
        let f = read_file_at(tmp.path(), "text.tiff").await.unwrap();
        assert_eq!((f.other_image.is_some(), f.text.as_deref()), (true, Some("text")));
        let f = read_file_at(tmp.path(), "most.tiff").await.unwrap();
        assert_eq!(
            (f.other_image.is_some(), f.binary, f.too_large),
            (true, None, Some(true))
        );
        let f = read_file_at(tmp.path(), "more.tiff").await.unwrap();
        assert_eq!((f.other_image, f.binary, f.too_large), (None, None, Some(true)));
    }

    #[tokio::test]
    async fn lists_reads_and_writes_inside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(root.join("src/sub")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("src/a.ts"), "export {};\n").unwrap();
        std::fs::write(root.join("README.md"), "hi").unwrap();
        std::fs::write(root.join("bin"), b"a\0b").unwrap();
        std::fs::write(root.join("p.png"), b"\x89PNG").unwrap();
        std::fs::write(tmp.path().join("secret"), "no").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("secret"), root.join("out")).unwrap();
        std::os::unix::fs::symlink("src", root.join("in")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("broken")).unwrap();

        let l = list_dir(&root, "").await.unwrap();
        assert_eq!(names(&l), ["in", "src", "bin", "broken", "out", "p.png", "README.md"]);
        let out = l.entries.iter().find(|e| e.name == "out").unwrap();
        assert_eq!(
            (out.kind, out.link, out.outside, out.size),
            (DirEntryKind::File, Some(true), Some(true), None)
        );
        let broken = l.entries.iter().find(|e| e.name == "broken").unwrap();
        assert_eq!((broken.kind, broken.link), (DirEntryKind::Other, Some(true)));
        assert_eq!(names(&list_dir(&root, "in").await.unwrap()), ["sub", "a.ts"]);
        assert_eq!(
            list_dir(&root, "README.md").await.unwrap_err().error,
            "フォルダーではありません：README.md"
        );
        assert_eq!(list_dir(&root, "nope").await.unwrap_err().error, "見つかりません：nope");
        assert_eq!(
            read_file_at(&root, "out").await.unwrap_err().error,
            "セッションのフォルダーの外を指すリンクは開けません。"
        );

        let f = read_file_at(&root, "src/a.ts").await.unwrap();
        assert_eq!(
            (f.text.as_deref(), f.size.0, f.writable),
            (Some("export {};\n"), 11, true)
        );
        assert_eq!(f.hash.as_deref(), Some(sha256(b"export {};\n").as_str()));
        assert_eq!(read_file_at(&root, "bin").await.unwrap().binary, Some(true));
        assert_eq!(
            read_file_at(&root, "p.png").await.unwrap().image.unwrap().data,
            "iVBORw=="
        );
        assert_eq!(
            read_file_at(&root, "src").await.unwrap_err().error,
            "フォルダーです：src"
        );

        let hash = f.hash.unwrap();
        let w = write_file_at(&root, "src/a.ts", "x", Some(&hash), false).await.unwrap();
        assert_eq!((w.size.0, w.hash), (1, sha256(b"x")));
        let e = write_file_at(&root, "src/a.ts", "y", Some(&hash), false)
            .await
            .unwrap_err();
        assert!(e.conflict);
        write_file_at(&root, "src/new.txt", "n", None, true).await.unwrap();
        assert_eq!(std::fs::read_to_string(root.join("src/new.txt")).unwrap(), "n");
        assert_eq!(
            write_file_at(&root, "src/new.txt", "n", None, true)
                .await
                .unwrap_err()
                .error,
            "同じ名前のファイルかフォルダーが、すでにあります：src/new.txt"
        );
        assert_eq!(
            write_file_at(&root, "README.md/x", "n", None, true)
                .await
                .unwrap_err()
                .error,
            "フォルダーではありません：README.md"
        );
        assert_eq!(
            write_file_at(&root, "nope.txt", "n", None, false)
                .await
                .unwrap_err()
                .error,
            "見つかりません：nope.txt"
        );
    }
}
