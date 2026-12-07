// The files Claude sends to the person with Claude Code's SendUserFile tool, for the conversation on the Gasho screen
// (media.ts): what each is shown as, and the parts of them that the Gasho server asks for as a browser shows or
// downloads them. The files are read where they are on the working server, when they are asked for. Only the files a
// session's conversation sent are read (TranscriptMeta::sent_files); the daemon checks that before reading.
use std::path::Path;

use base64::Engine;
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
/// (it runs no script there). Any other file is told as bytes only (OTHER_MIME), for a browser to download.
fn media_type(file: &str) -> Option<(SentFileKind, &'static str)> {
    use SentFileKind::{Image, Video};
    Some(match extname(file).to_lowercase().as_str() {
        ".png" => (Image, "image/png"),
        ".jpg" | ".jpeg" => (Image, "image/jpeg"),
        ".gif" => (Image, "image/gif"),
        ".webp" => (Image, "image/webp"),
        ".avif" => (Image, "image/avif"),
        ".bmp" => (Image, "image/bmp"),
        ".svg" => (Image, "image/svg+xml"),
        ".mp4" | ".m4v" => (Video, "video/mp4"),
        ".mov" => (Video, "video/quicktime"),
        ".webm" => (Video, "video/webm"),
        ".ogv" => (Video, "video/ogg"),
        _ => return None,
    })
}

/// `path.extname(p)`: from the last "." of the last part of the path, unless the part starts with it.
pub fn extname(p: &str) -> &str {
    let p = p.trim_end_matches('/');
    let base = &p[p.rfind('/').map_or(0, |i| i + 1)..];
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    }
}

/// `path.normalize(p)` of an absolute path: without "." and "..", and the slashes doubled, keeping a trailing one.
fn normalize_abs(p: &str) -> String {
    let out = resolve(Path::new(p)).to_string_lossy().into_owned();
    if p.ends_with('/') && out != "/" {
        format!("{out}/")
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
                let abs = if p.starts_with('/') {
                    Some(normalize_abs(p))
                } else {
                    match cwd {
                        Some(cwd) if cwd.starts_with('/') && !p.is_empty() => {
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

fn failed_by(e: &std::io::Error) -> MediaFailed {
    match code_of(e) {
        Some(libc::ENOENT | libc::ENOTDIR) => MediaFailed {
            error: "ファイルがありません（消されたか、移された）。".into(),
            not_found: true,
        },
        Some(libc::EACCES | libc::EPERM) => failed("ファイルを読む権限がありません。"),
        Some(libc::EISDIR) => failed("フォルダーです。"),
        _ => failed(&format!("ファイルを読めませんでした：{e}")),
    }
}

/// `length` bytes (at most MAX_MEDIA_PART; 0 for only what the file is) from `offset` of the file `file`, an absolute
/// path. Fewer at the end of the file; none from beyond it.
pub async fn read_media_part(file: &str, offset: Int, length: Int) -> Result<MediaPart, MediaFailed> {
    if !file.starts_with('/') {
        return Err(failed("パスの指定が正しくありません。"));
    }
    const SAFE: i64 = (1 << 53) - 1;
    let (offset, length) = (offset.0, length.0);
    if !(0..=SAFE).contains(&offset) || !(0..=MAX_MEDIA_PART).contains(&length) {
        return Err(failed("読む範囲の指定が正しくありません。"));
    }
    let mime = media_type(file).map_or(OTHER_MIME, |(_, mime)| mime);
    let mut fh = tokio::fs::File::open(file).await.map_err(|e| failed_by(&e))?;
    let st = fh.metadata().await.map_err(|e| failed_by(&e))?;
    // A FIFO or a device would block, or never end.
    if !st.is_file() {
        return Err(failed("ふつうのファイルではありません。"));
    }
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

#[cfg(test)]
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
}
