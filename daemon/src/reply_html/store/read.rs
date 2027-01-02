// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How the HTML that an agent names is read from its session's folder: step by step, each file and folder opened in the
// folder opened before it and never through a symbolic link. What is outside cannot be reached, though the folder
// changes meanwhile.
use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use super::{Files, Found, PAGE, Page};
use crate::reply_html::text::{self, NAME, one_line};

/// The most bytes of a whole ticket; its files; its pages; how deep its folders go.
const WHOLE: u64 = 50 * 1024 * 1024;
pub(super) const FILES: usize = 500;
pub(super) const PAGES: usize = 50;
const DEEP: usize = 16;

/// The list of the pages in a folder (a yaml-to-html bundle's), and where that keeps them.
const LIST: &str = "views.json";
const LISTED_IN: &str = "views";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Folder,
    File,
    Link,
    Other,
}

pub(super) const NONE: &str = "そのファイルもフォルダーもありません";
pub(super) const LINK: &str =
    "シンボリックリンクは出せません。中身のファイルを、セッションのフォルダーの中に置いてください";
pub(super) const NOT_HTML: &str = "HTML のファイル（.html）か、HTML の入ったフォルダーを渡します";

pub(super) fn read(folder: &Path, asked: &str) -> Result<Found, String> {
    let shown = one_line(asked, NAME);
    let no = |why: &str| format!("{why}：{shown}");
    let steps = steps_to(folder, asked).ok_or_else(|| {
        no("セッションのフォルダーの中にある HTML だけを出せます。フォルダーの中に置いてから渡してください")
    })?;
    let mut at = File::open(folder).map_err(|e| format!("セッションのフォルダーを開けませんでした：{e}"))?;
    let mut real = folder.to_path_buf();
    let mut kind = Kind::Folder;
    for (n, step) in steps.iter().enumerate() {
        kind = kind_of(&at, step).ok_or_else(|| no(NONE))?;
        match kind {
            Kind::Link => return Err(no(LINK)),
            Kind::Folder => {
                at = open_in(&at, step, true).map_err(|_| no(NONE))?;
                real.push(step);
            }
            Kind::File if n + 1 == steps.len() => {}
            _ => return Err(no(NONE)),
        }
    }
    let name = |steps: &[OsString]| steps.iter().map(|s| s.to_string_lossy()).collect::<Vec<_>>().join("/");
    if kind == Kind::Folder {
        let (pages, files) = read_folder(&at, &real).map_err(|e| no(&e))?;
        let path = if steps.is_empty() {
            "./".into()
        } else {
            name(&steps) + "/"
        };
        return Ok(Found {
            path: one_line(&path, NAME),
            pages,
            files,
        });
    }
    let last = steps.last().map(OsString::as_os_str).unwrap_or_default();
    let file = last.to_string_lossy().into_owned();
    if !is_html(&file) {
        return Err(no(NOT_HTML));
    }
    let bytes = read_file(&at, last, PAGE).map_err(|e| match e {
        None => no("HTML が大きすぎます（1 ページ 10MB まで）"),
        Some(e) => no(&format!("読めませんでした（{e}）")),
    })?;
    let files = BTreeMap::from([(file.clone(), bytes)]);
    Ok(Found {
        path: one_line(&name(&steps), NAME),
        pages: vec![page(1, None, file, &files)],
        files,
    })
}

/// The way from `folder` to `asked` (from there, or a whole path), without opening what is in it; None: it leads out.
fn steps_to(folder: &Path, asked: &str) -> Option<Vec<OsString>> {
    let asked = asked.trim();
    if asked.is_empty() || asked.contains('\0') {
        return None;
    }
    let clean = |p: &Path| {
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    };
    let whole = clean(&folder.join(asked));
    let real = folder.canonicalize().ok();
    let within = |f: &Path| whole.strip_prefix(f).ok().map(Path::to_path_buf);
    let inside = within(&clean(folder)).or_else(|| {
        let real = real?;
        // Or by another name of the folder: in macOS /tmp is a link to /private/tmp.
        within(&real).or_else(|| {
            let same = |f: &&Path| f.canonicalize().is_ok_and(|f| f == real);
            within(whole.ancestors().find(same)?)
        })
    })?;
    Some(inside.iter().map(OsStr::to_os_string).collect())
}

pub(super) fn c_name(name: &OsStr) -> std::io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

/// What `name` in the open folder is, itself and not what it leads to.
fn kind_of(folder: &File, name: &OsStr) -> Option<Kind> {
    let name = c_name(name).ok()?;
    // SAFETY: the folder is open, the name ends with a NUL, and `stat` is only read once it was filled in.
    let mode = unsafe {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let r = libc::fstatat(
            folder.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        );
        if r != 0 {
            return None;
        }
        stat.assume_init().st_mode
    };
    Some(match mode & libc::S_IFMT {
        libc::S_IFDIR => Kind::Folder,
        libc::S_IFREG => Kind::File,
        libc::S_IFLNK => Kind::Link,
        _ => Kind::Other,
    })
}

/// Opens `name` in the open folder; never through a link, and without waiting for one that is a pipe.
pub(super) fn open_in(folder: &File, name: &OsStr, is_folder: bool) -> std::io::Result<File> {
    let name = c_name(name)?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let flags = if is_folder { flags | libc::O_DIRECTORY } else { flags };
    // SAFETY: the folder is open and the name ends with a NUL; what is opened is owned here alone.
    unsafe {
        let fd = libc::openat(folder.as_raw_fd(), name.as_ptr(), flags);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(File::from_raw_fd(fd))
    }
}

/// A file's bytes, `most` at most; Err(None): it has more.
pub(super) fn read_file(folder: &File, name: &OsStr, most: u64) -> Result<Vec<u8>, Option<std::io::Error>> {
    let file = open_in(folder, name, false).map_err(Some)?;
    if !file.metadata().map_err(Some)?.is_file() {
        return Err(Some(std::io::ErrorKind::InvalidInput.into()));
    }
    let mut bytes = Vec::new();
    file.take(most + 1).read_to_end(&mut bytes).map_err(Some)?;
    if bytes.len() as u64 > most {
        Err(None)
    } else {
        Ok(bytes)
    }
}

/// Every file of an open folder but the hidden ones, which are seldom meant to be shown, and its pages.
fn read_folder(folder: &File, real: &Path) -> Result<(Vec<Page>, Files), String> {
    let mut files = Files::new();
    let mut left = WHOLE;
    let mut to_read = vec![(
        folder.try_clone().map_err(|e| e.to_string())?,
        real.to_path_buf(),
        String::new(),
        0,
    )];
    while let Some((at, real, before, depth)) = to_read.pop() {
        // Only names are taken from here: each is looked for in the folder that is open.
        let names = std::fs::read_dir(&real).into_iter().flatten().flatten();
        for name in names.map(|e| e.file_name()) {
            let Some(n) = name.to_str().filter(|n| !n.starts_with('.')) else {
                continue;
            };
            let place = format!("{before}{n}");
            match kind_of(&at, &name) {
                Some(Kind::Folder) if depth < DEEP => {
                    if let Ok(inner) = open_in(&at, &name, true) {
                        to_read.push((inner, real.join(&name), place + "/", depth + 1));
                    }
                }
                Some(Kind::File) => {
                    let bytes = match read_file(&at, &name, left) {
                        Ok(b) => b,
                        Err(None) => return Err("フォルダーが大きすぎます（合わせて 50MB まで）".into()),
                        Err(Some(e)) => return Err(format!("{} を読めませんでした（{e}）", one_line(&place, NAME))),
                    };
                    left -= bytes.len() as u64;
                    files.insert(place, bytes);
                    if files.len() > FILES {
                        return Err("フォルダーのファイルが多すぎます（500 まで）".into());
                    }
                }
                _ => {}
            }
        }
    }
    let pages = pages_of(&files)?;
    if pages.len() > PAGES {
        return Err("ページが多すぎます（50 まで）".into());
    }
    Ok((pages, files))
}

/// The pages of a folder: those that its views.json lists, else index.html and the others beside it.
fn pages_of(files: &Files) -> Result<Vec<Page>, String> {
    let mut found: Vec<(Option<String>, String)> = Vec::new();
    if let Some(list) = files.get(LIST) {
        let list: serde_json::Value =
            serde_json::from_slice(list).map_err(|e| format!("{LIST} を読めませんでした（{e}）"))?;
        let views = list.as_array().or_else(|| list["views"].as_array());
        let views = views.ok_or_else(|| format!("{LIST} に views の一覧がありません"))?;
        for v in views {
            let wanted = v["file"].as_str().unwrap_or_default();
            // By its name in the list, it is a file of the folder or none: `..` and a whole path name none.
            let named = wanted.strip_prefix("./").unwrap_or(wanted);
            let file = [named.to_string(), format!("{LISTED_IN}/{named}")]
                .into_iter()
                .find(|f| files.contains_key(f) && is_html(f))
                .ok_or_else(|| {
                    format!(
                        "{LIST} の「{}」が、フォルダーの中にありません（.html だけ）",
                        one_line(wanted, NAME)
                    )
                })?;
            let label = ["label", "title"].iter().find_map(|k| v[*k].as_str());
            if !found.iter().any(|(_, f)| *f == file) {
                found.push((label.map(str::to_string), file));
            }
        }
    } else {
        let mut beside: Vec<&String> = files.keys().filter(|f| !f.contains('/') && is_html(f)).collect();
        beside.sort_by_key(|f| !matches!(f.as_str(), "index.html" | "index.htm"));
        found.extend(beside.into_iter().map(|f| (None, f.clone())));
    }
    if found.is_empty() {
        return Err(NOT_HTML.into());
    }
    let numbered = found.into_iter().zip(1..);
    Ok(numbered.map(|((label, file), n)| page(n, label, file, files)).collect())
}

fn page(n: usize, label: Option<String>, file: String, files: &Files) -> Page {
    let source = files.get(&file).map(|b| String::from_utf8_lossy(b)).unwrap_or_default();
    let line = |s: String| Some(one_line(s.trim(), NAME)).filter(|s| !s.trim().is_empty());
    let name = file.rsplit('/').next().unwrap_or(&file).to_string();
    let title = label.and_then(line).or_else(|| text::title_of(&source).and_then(line));
    // Its style sheets and scripts may answer for it.
    let linked = source.contains("<link") || source.contains("src=");
    let beside = files
        .iter()
        .filter(|(f, _)| linked && (f.ends_with(".css") || f.ends_with(".js")));
    let beside: Vec<_> = beside.map(|(_, b)| String::from_utf8_lossy(b)).collect();
    let any = |f: fn(&str) -> bool| f(&source) || beside.iter().any(|b| f(b));
    Page {
        id: format!("p{n}"),
        title: title.unwrap_or_else(|| one_line(&name, NAME)),
        media: any(text::asks_media),
        address: any(text::asks_address),
        file,
    }
}

fn is_html(file: &str) -> bool {
    let end = file.rsplit('.').next().unwrap_or_default();
    end.eq_ignore_ascii_case("html") || end.eq_ignore_ascii_case("htm")
}
