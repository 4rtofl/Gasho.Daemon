// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files Claude sends to the person with Claude Code's SendUserFile tool, for the conversation on the Gasho screen
// (media.ts): what each is shown as, and the parts of them that the Gasho server asks for as a browser shows or
// downloads them. The files are read where they are on the working server, when they are asked for. Only the files a
// session's conversation sent are read (TranscriptMeta::sent_files), those the user attached to it, in its attachment
// folders, and those in the session's folder, as files.rs reads them (file_in); the daemon checks that before reading.
use std::path::{MAIN_SEPARATOR, Path, PathBuf, is_separator};

use base64::Engine;
use gasho_os::errno;
use gasho_os::fs::OpenCarefully;
use gasho_protocol::{Int, MediaPart, SentFile, SentFileKind};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::files::{code_of, mtime_ms};
use crate::js::trim;
use crate::util::{js_len, resolve};

/// The tool, and the most files one call names that are shown (Claude sends a few at a time).
pub const SEND_FILE_TOOL: &str = "SendUserFile";
const MAX_FILES_PER_CALL: usize = 50;
const MAX_PATH: usize = 4096;

/// The most a part of a file can hold: about 1.4 MB as base64, well within a WebSocket message (16 MB).
pub const MAX_MEDIA_PART: i64 = 1024 * 1024;

/// The type a browser is told for a file that is neither an image nor a video.
const OTHER_MIME: &str = "application/octet-stream";

/// Images and videos, by the extension of their names, and the type a browser is told. SVG is shown as an image too
/// (it runs no script there). An ICO, a TIFF and a HEIC say their type, but are listed as files to save: not every screen
/// draws them. Any other file is told as bytes only (OTHER_MIME), for a browser to download.
fn media_type(file: &str) -> Option<(SentFileKind, &'static str)> {
    use SentFileKind::{File, Image, Video};
    Some(match extname(file).to_lowercase().as_str() {
        ".png" => (Image, "image/png"),
        ".jpg" | ".jpeg" => (Image, "image/jpeg"),
        ".gif" => (Image, "image/gif"),
        ".webp" => (Image, "image/webp"),
        ".avif" => (Image, "image/avif"),
        ".bmp" => (Image, "image/bmp"),
        ".svg" => (Image, "image/svg+xml"),
        ".ico" => (File, "image/x-icon"),
        ".tif" | ".tiff" => (File, "image/tiff"),
        ".heic" => (File, "image/heic"),
        ".heif" => (File, "image/heif"),
        ".mp4" | ".m4v" => (Video, "video/mp4"),
        ".mov" => (Video, "video/quicktime"),
        ".webm" => (Video, "video/webm"),
        ".ogv" => (Video, "video/ogg"),
        _ => return None,
    })
}

/// The type a browser is told of the file `file`, by its name.
pub fn mime_of(file: &str) -> &'static str {
    media_type(file).map_or(OTHER_MIME, |(_, mime)| mime)
}

/// `path.extname(p)`: from the last "." of the last part of the path, unless the part starts with it.
pub fn extname(p: &str) -> &str {
    let p = p.trim_end_matches(is_separator);
    let base = &p[p.rfind(is_separator).map_or(0, |i| i + 1)..];
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    }
}

/// `path.normalize(p)` of an absolute path: without "." and "..", and the slashes doubled, keeping a trailing one.
fn normalize_abs(p: &str) -> String {
    let out = resolve(Path::new(p)).to_string_lossy().into_owned();
    if p.ends_with(is_separator) && !out.ends_with(MAIN_SEPARATOR) {
        format!("{out}{MAIN_SEPARATOR}")
    } else {
        out
    }
}

/// What a file is shown as, by the extension of its name.
pub fn sent_file_kind(file: &str) -> SentFileKind {
    media_type(file).map_or(SentFileKind::File, |(kind, _)| kind)
}

/// The files a call of SendUserFile names (`files`, from `cwd` when not absolute), or None when its input is not that
/// shape (an older or newer Claude Code): the call is then shown as a tool call.
pub fn sent_files(input: Option<&Value>, cwd: Option<&str>) -> Option<Vec<SentFile>> {
    let files = input?.as_object()?.get("files")?.as_array()?;
    if files.is_empty() || !files.iter().all(Value::is_string) {
        return None;
    }
    Some(
        files
            .iter()
            .take(MAX_FILES_PER_CALL)
            .filter_map(Value::as_str)
            .map(|given| {
                let p = trim(given);
                let abs = if Path::new(p).is_absolute() {
                    Some(normalize_abs(p))
                } else {
                    match cwd {
                        Some(cwd) if Path::new(cwd).is_absolute() && !p.is_empty() => {
                            Some(resolve(&Path::new(cwd).join(p)).to_string_lossy().into_owned())
                        }
                        _ => None,
                    }
                };
                match abs {
                    Some(abs) if js_len(&abs) <= MAX_PATH && !abs.contains('\0') => SentFile {
                        kind: sent_file_kind(&abs),
                        path: abs,
                    },
                    _ => SentFile {
                        path: given.to_string(),
                        kind: SentFileKind::File,
                    },
                }
            })
            .collect(),
    )
}

/// Why a file Claude sent cannot be read (`not_found`: it is not there), for the person who wants to see it.
#[derive(Debug, PartialEq)]
pub struct MediaFailed {
    pub error: String,
    pub not_found: bool,
}

fn failed(error: &str) -> MediaFailed {
    MediaFailed {
        error: error.into(),
        not_found: false,
    }
}

fn not_a_file() -> MediaFailed {
    failed("ふつうのファイルではありません。")
}

fn failed_by(e: &std::io::Error) -> MediaFailed {
    match code_of(e) {
        Some(errno::ENOENT | errno::ENOTDIR) => MediaFailed {
            error: "ファイルがありません（消されたか、移された）。".into(),
            not_found: true,
        },
        Some(errno::EACCES | errno::EPERM) => failed("ファイルを読む権限がありません。"),
        Some(errno::EISDIR) => failed("フォルダーです。"),
        _ => failed(&format!("ファイルを読めませんでした：{e}")),
    }
}

/// A file in one of the folders `dirs` a session shows the files of: its attachment folders, where gasho-daemon saved
/// what the user attached (save_attachments), and its own folder. None when `file` is not in one of them, also when a
/// link there points out of it. Else the file it names with the links followed, to read, or why it cannot be.
pub async fn file_in(dirs: &[PathBuf], file: &str) -> Option<Result<PathBuf, MediaFailed>> {
    if !Path::new(file).is_absolute() {
        return None;
    }
    let asked = resolve(Path::new(file));
    let mut failed = None;
    // One of the folders may be in another: a file is read when any of them holds it.
    for dir in dirs.iter().map(|d| resolve(d)) {
        if asked == dir {
            continue;
        }
        match tokio::try_join!(
            gasho_os::fs::real_path_async(&dir),
            gasho_os::fs::real_path_async(&asked)
        ) {
            // Also by another path of the folder: one through a link to it, or one of other letters macOS takes for it.
            Ok((real_dir, real)) if real.starts_with(&real_dir) => return Some(Ok(real)),
            // Whether a file is there is told of a path in the folder alone, one through a link out of it too, as file.get
            // tells it.
            Err(e) if asked.starts_with(&dir) => failed = Some(Err(failed_by(&e))),
            _ => {}
        }
    }
    failed
}

/// The file `file` opened to read, and what it is, when it is a plain file. One may be put in its place after it was
/// known to be one: O_NONBLOCK keeps the open of a FIFO from waiting for a writer, and what was opened is known again.
/// On a plain file the flag changes nothing (Linux and macOS alike).
async fn open_plain(file: &Path) -> Result<(tokio::fs::File, std::fs::Metadata), MediaFailed> {
    let fh = tokio::fs::OpenOptions::new()
        .read(true)
        .without_waiting()
        .open(file)
        .await
        .map_err(|e| failed_by(&e))?;
    let st = fh.metadata().await.map_err(|e| failed_by(&e))?;
    if !st.is_file() {
        return Err(not_a_file());
    }
    Ok((fh, st))
}

/// `length` bytes (at most MAX_MEDIA_PART; 0 for only what the file is) from `offset` of the file `file`, an absolute
/// path. Fewer at the end of the file; none from beyond it.
pub async fn read_media_part(file: impl AsRef<Path>, offset: Int, length: Int) -> Result<MediaPart, MediaFailed> {
    let file = file.as_ref();
    let mime = mime_of(&file.to_string_lossy());
    read_part_as(file, mime, offset, length).await
}

/// The same of a file whose type is known to be `mime`.
pub async fn read_part_as(file: &Path, mime: &str, offset: Int, length: Int) -> Result<MediaPart, MediaFailed> {
    if !file.is_absolute() {
        return Err(failed("パスの指定が正しくありません。"));
    }
    const SAFE: i64 = (1 << 53) - 1;
    let (offset, length) = (offset.0, length.0);
    if !(0..=SAFE).contains(&offset) || !(0..=MAX_MEDIA_PART).contains(&length) {
        return Err(failed("読む範囲の指定が正しくありません。"));
    }
    // A FIFO or a device would block, or never end: it is not opened. The open of a FIFO waits for a writer, so this is
    // known before it (from what a symbolic link points to, as the open follows it).
    let st = tokio::fs::metadata(file).await.map_err(|e| failed_by(&e))?;
    if !st.is_file() {
        return Err(not_a_file());
    }
    let (mut fh, st) = open_plain(file).await?;
    let size = st.len() as i64;
    let want = length.min(size - offset).max(0) as usize;
    let mut buf = vec![0u8; want];
    let mut n = 0;
    if want > 0 {
        fh.seek(std::io::SeekFrom::Start(offset as u64))
            .await
            .map_err(|e| failed_by(&e))?;
        while n < want {
            let read = fh.read(&mut buf[n..]).await.map_err(|e| failed_by(&e))?;
            if read == 0 {
                break;
            }
            n += read;
        }
    }
    Ok(MediaPart {
        mime: mime.into(),
        size: Int(size),
        mtime: Int(mtime_ms(&st)),
        offset: Int(offset),
        data: base64::engine::general_purpose::STANDARD.encode(&buf[..n]),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds_by_extension() {
        assert_eq!(sent_file_kind("/a/b.PNG"), SentFileKind::Image);
        assert_eq!(sent_file_kind("/a/b.mov"), SentFileKind::Video);
        assert_eq!(sent_file_kind("/a/b.pdf"), SentFileKind::File);
        assert_eq!(sent_file_kind("/a/.png"), SentFileKind::File);
        assert_eq!(extname("/a/b.tar.gz"), ".gz");
        assert_eq!(extname("/a/b."), ".");
    }

    #[test]
    fn files_of_a_call() {
        let input = json!({"files": ["/tmp/a.png", "shot.mp4", " /x/../y/z.txt ", ""]});
        let files = sent_files(Some(&input), Some("/work")).unwrap();
        let got: Vec<(&str, SentFileKind)> = files.iter().map(|f| (f.path.as_str(), f.kind)).collect();
        assert_eq!(
            got,
            vec![
                ("/tmp/a.png", SentFileKind::Image),
                ("/work/shot.mp4", SentFileKind::Video),
                ("/y/z.txt", SentFileKind::File),
                ("", SentFileKind::File),
            ]
        );
        // Relative without a folder: kept as given, as a file.
        let files = sent_files(Some(&json!({"files": ["a.png"]})), None).unwrap();
        assert_eq!((files[0].path.as_str(), files[0].kind), ("a.png", SentFileKind::File));
        assert!(sent_files(Some(&json!({"files": []})), None).is_none());
        assert!(sent_files(Some(&json!({"files": [1]})), None).is_none());
        assert!(sent_files(Some(&json!({"file": "a"})), None).is_none());
    }

    #[tokio::test]
    async fn parts_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.png");
        std::fs::write(&f, b"0123456789").unwrap();
        let f = f.to_str().unwrap();
        let p = read_media_part(f, Int(2), Int(3)).await.unwrap();
        assert_eq!(
            (p.data.as_str(), p.size.0, p.offset.0, p.mime.as_str()),
            ("MjM0", 10, 2, "image/png")
        );
        let p = read_media_part(f, Int(8), Int(5)).await.unwrap();
        assert_eq!(p.data, "ODk=");
        let p = read_media_part(f, Int(20), Int(5)).await.unwrap();
        assert_eq!(p.data, "");
        assert_eq!(
            read_media_part(f, Int(0), Int(MAX_MEDIA_PART + 1))
                .await
                .unwrap_err()
                .error,
            "読む範囲の指定が正しくありません。"
        );
        assert_eq!(
            read_media_part("a.png", Int(0), Int(1)).await.unwrap_err().error,
            "パスの指定が正しくありません。"
        );
        let gone = dir.path().join("gone.png");
        let e = read_media_part(gone.to_str().unwrap(), Int(0), Int(1))
            .await
            .unwrap_err();
        assert!(e.not_found);
        // These say what they are too, but are listed as files to save: not every screen draws them.
        for (name, mime) in [
            ("a.ico", "image/x-icon"),
            ("a.tif", "image/tiff"),
            ("a.tiff", "image/tiff"),
            ("a.heic", "image/heic"),
            ("a.heif", "image/heif"),
            ("B.ICO", "image/x-icon"),
            ("B.TIFF", "image/tiff"),
            ("B.HEIC", "image/heic"),
        ] {
            let image = dir.path().join(name);
            std::fs::write(&image, b"xyz").unwrap();
            let image = image.to_str().unwrap();
            let p = read_media_part(image, Int(1), Int(5)).await.unwrap();
            assert_eq!((p.data.as_str(), p.mime.as_str()), ("eXo=", mime), "{name}");
            assert_eq!(sent_file_kind(image), SentFileKind::File, "{name}");
        }
        // Any other file is read too, as bytes only.
        for name in ["a.txt", "b.zip", "c.pdf", "d.csv", "noext"] {
            let other = dir.path().join(name);
            std::fs::write(&other, b"xyz").unwrap();
            let p = read_media_part(other.to_str().unwrap(), Int(1), Int(5)).await.unwrap();
            assert_eq!(
                (p.data.as_str(), p.size.0, p.mime.as_str()),
                ("eXo=", 3, "application/octet-stream"),
                "{name}"
            );
        }
        // Still only a plain file: a folder is not read.
        let sub = dir.path().join("sub.zip");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(
            read_media_part(sub.to_str().unwrap(), Int(0), Int(1))
                .await
                .unwrap_err()
                .error,
            "ふつうのファイルではありません。"
        );
    }

    /// A FIFO at `file`, for the tests.
    fn mkfifo(file: &Path) {
        let c = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{}", file.display());
    }

    #[tokio::test]
    async fn a_fifo_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["x.png", "noext"] {
            let fifo = dir.path().join(name);
            mkfifo(&fifo);
            let fifo = fifo.to_str().unwrap();
            let e = tokio::time::timeout(std::time::Duration::from_secs(5), read_media_part(fifo, Int(0), Int(1)))
                .await
                .expect("not waiting for a writer")
                .unwrap_err();
            assert_eq!(e.error, "ふつうのファイルではありません。", "{name}");
            // As when one is put in the place of a plain file after it was known to be one: still not waited for.
            let e = tokio::time::timeout(std::time::Duration::from_secs(5), open_plain(Path::new(fifo)))
                .await
                .expect("not waiting for a writer")
                .unwrap_err();
            assert_eq!(e.error, "ふつうのファイルではありません。", "{name}");
        }
        // A link to a FIFO is not waited for either.
        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(dir.path().join("x.png"), &link).unwrap();
        let e = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            read_media_part(link.to_str().unwrap(), Int(0), Int(1)),
        )
        .await
        .expect("not waiting for a writer")
        .unwrap_err();
        assert_eq!(e.error, "ふつうのファイルではありません。");
    }
}
