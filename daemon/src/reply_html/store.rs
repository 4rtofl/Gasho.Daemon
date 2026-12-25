// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML that agents put in their replies, as it was when they did: each ticket has a folder of its own with a copy of
// the files, and what says whose it is. A page is drawn from the copy alone, by the names in its list, so that nothing
// a page asks for can name another file.
//
// The files are read from the session's folder step by step, each opened in the folder opened before it and never
// through a symbolic link: what is outside cannot be reached, though the folder changes meanwhile.
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use gasho_protocol::{ReplyHtml, ReplyHtmlPagesItem};
use serde::{Deserialize, Serialize};

use super::text::{self, NAME, one_line};
use crate::log;

/// The most bytes of one page, and of a whole ticket; its files; its pages.
pub const PAGE: u64 = 10 * 1024 * 1024;
const WHOLE: u64 = 50 * 1024 * 1024;
const FILES: usize = 500;
const PAGES: usize = 50;
/// The most bytes that one session keeps.
const SESSION: u64 = 500 * 1024 * 1024;
const DEEP: usize = 16;

/// The file in a ticket's folder that says what it is. One without it was cut off as it was made.
const CARD: &str = "ticket.json";
/// The list of the pages in a folder (a yaml-to-html bundle's), and where that keeps them.
const LIST: &str = "views.json";
const LISTED_IN: &str = "views";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: String,
    pub title: String,
    /// Its name among the files ("views/01.html").
    pub file: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub media: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub address: bool,
}

impl Page {
    /// Whether it answers a change of the theme.
    pub fn themed(&self) -> bool {
        self.media || self.address
    }
}

/// What a ticket names, as it is kept.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Card {
    /// Where it came from, from the session's folder.
    path: String,
    pages: Vec<Page>,
    /// Each file by its name, and its number in the ticket's folder.
    files: BTreeMap<String, usize>,
    bytes: u64,
    /// The sessions that have it: the one that put it in a reply, and its forks.
    sessions: Vec<String>,
}

pub struct Bundle {
    pub ticket: String,
    pub path: String,
    pub pages: Vec<Page>,
    files: BTreeMap<String, usize>,
    dir: PathBuf,
}

impl Bundle {
    #[cfg(test)]
    fn has(&self, file: &str) -> bool {
        self.files.contains_key(file)
    }

    /// A file of it as it was; None: it has none of that name, or lost it.
    pub fn read(&self, file: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.join(self.files.get(file)?.to_string())).ok()
    }

    /// The bytes of a file of it.
    pub fn size(&self, file: &str) -> Option<u64> {
        let kept = std::fs::metadata(self.dir.join(self.files.get(file)?.to_string()));
        kept.ok().map(|m| m.len())
    }

    /// Whether a folder was put in the reply, and not a single file.
    pub fn is_folder(&self) -> bool {
        self.path.ends_with('/')
    }

    /// As the transcript tells of it.
    pub fn told(&self) -> ReplyHtml {
        let pages = self.pages.iter().map(|p| ReplyHtmlPagesItem {
            id: p.id.clone(),
            title: p.title.clone(),
        });
        ReplyHtml {
            pages: pages.collect(),
            path: self.path.clone(),
            ticket: self.ticket.clone(),
        }
    }
}

struct Kept {
    bundle: Arc<Bundle>,
    bytes: u64,
    sessions: Vec<String>,
}

pub struct Store {
    dir: PathBuf,
    /// By ticket.
    kept: Mutex<HashMap<String, Kept>>,
}

impl Store {
    /// The tickets in `dir`, which only this user may read.
    pub fn new(dir: PathBuf) -> Store {
        let mut kept = HashMap::new();
        for folder in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let (name, folder) = (folder.file_name(), folder.path());
            let card = match std::fs::read(folder.join(CARD)) {
                Ok(b) => serde_json::from_slice::<Card>(&b).ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => continue,
            };
            match (card, name.to_str().filter(|n| text::is_ticket(n))) {
                (Some(c), Some(ticket)) if !c.pages.is_empty() && !c.sessions.is_empty() => {
                    kept.insert(ticket.to_string(), keep(ticket, folder, c));
                }
                // Its making or its removal was cut off.
                _ => {
                    let _ = std::fs::remove_dir_all(&folder);
                }
            }
        }
        Store {
            dir,
            kept: Mutex::new(kept),
        }
    }

    /// Copies the HTML at `asked` (a file, or a folder of them) in the session's folder, and gives it a ticket. Err:
    /// why not, for the agent. Blocks.
    pub fn put(&self, session: &str, folder: &Path, asked: &str) -> Result<Arc<Bundle>, String> {
        let Found { path, pages, files } = read(folder, asked)?;
        let bytes = files.values().map(|b| b.len() as u64).sum();
        let had: u64 = {
            let kept = self.kept.lock().unwrap();
            let own = kept.values().filter(|k| k.sessions.iter().any(|s| s == session));
            own.map(|k| k.bytes).sum()
        };
        if had + bytes > SESSION {
            return Err("このセッションで返答に出した HTML が、合わせて 500MB を超えるため、出せません。".into());
        }
        let failed = |e: std::io::Error| format!("HTML の写しを作れませんでした：{e}");
        let ticket = new_ticket().map_err(failed)?;
        let made = self.dir.join(format!(".new-{ticket}"));
        let card = Card {
            path,
            pages,
            files: files.keys().cloned().zip(0..).collect(),
            bytes,
            sessions: vec![session.to_string()],
        };
        let write = || {
            private_folder(&made)?;
            for (n, b) in files.values().enumerate() {
                private_file(&made.join(n.to_string()), b)?;
            }
            write_card(&made, &card)?;
            std::fs::rename(&made, self.dir.join(&ticket))
        };
        write().map_err(|e| {
            let _ = std::fs::remove_dir_all(&made);
            failed(e)
        })?;
        let k = keep(&ticket, self.dir.join(&ticket), card);
        let bundle = k.bundle.clone();
        self.kept.lock().unwrap().insert(ticket, k);
        Ok(bundle)
    }

    /// What the ticket names, if the session has it.
    pub fn get(&self, session: &str, ticket: &str) -> Option<Arc<Bundle>> {
        let kept = self.kept.lock().unwrap();
        let k = kept.get(ticket)?;
        k.sessions.iter().any(|s| s == session).then(|| k.bundle.clone())
    }

    /// What the tickets in a text of the session's agent name; None without any.
    pub fn told(&self, session: &str, said: &str) -> Option<Vec<ReplyHtml>> {
        let tickets = text::tickets_in(said, |t| self.get(session, t).is_some());
        let told: Vec<ReplyHtml> = tickets
            .iter()
            .filter_map(|t| Some(self.get(session, t)?.told()))
            .collect();
        (!told.is_empty()).then_some(told)
    }

    /// The sessions that have any.
    pub fn sessions(&self) -> Vec<String> {
        let kept = self.kept.lock().unwrap();
        let mut all: Vec<String> = kept.values().flat_map(|k| k.sessions.clone()).collect();
        all.sort();
        all.dedup();
        all
    }

    /// The session goes on under another ID.
    pub fn rekey(&self, from: &str, to: &str) {
        self.change(|s| {
            let had = s.iter().any(|x| x == from);
            s.retain(|x| x != from);
            if had && !s.iter().any(|x| x == to) {
                s.push(to.to_string());
            }
            had
        });
    }

    /// `to` is a fork of `from`: the tickets in the conversation it took over are its own too.
    pub fn fork(&self, from: &str, to: &str) {
        self.change(|s| {
            let gets = s.iter().any(|x| x == from) && !s.iter().any(|x| x == to);
            if gets {
                s.push(to.to_string());
            }
            gets
        });
    }

    /// The session is over: what no other has goes.
    pub fn forget(&self, session: &str) {
        self.change(|s| {
            let n = s.len();
            s.retain(|x| x != session);
            s.len() != n
        });
    }

    /// Has `f` change the sessions of each ticket; it says whether it did.
    fn change(&self, mut f: impl FnMut(&mut Vec<String>) -> bool) {
        let mut kept = self.kept.lock().unwrap();
        kept.retain(|ticket, k| {
            if !f(&mut k.sessions) {
                return true;
            }
            let written = if k.sessions.is_empty() {
                std::fs::remove_dir_all(&k.bundle.dir)
            } else {
                let b = &k.bundle;
                let card = Card {
                    path: b.path.clone(),
                    pages: b.pages.clone(),
                    files: b.files.clone(),
                    bytes: k.bytes,
                    sessions: k.sessions.clone(),
                };
                write_card(&b.dir, &card)
            };
            if let Err(e) = written.or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }) {
                log!("reply html: could not change whose {ticket} is: {e}");
            }
            !k.sessions.is_empty()
        });
    }
}

fn keep(ticket: &str, dir: PathBuf, c: Card) -> Kept {
    Kept {
        bundle: Arc::new(Bundle {
            ticket: ticket.to_string(),
            path: c.path,
            pages: c.pages,
            files: c.files,
            dir,
        }),
        bytes: c.bytes,
        sessions: c.sessions,
    }
}

pub(super) fn private_folder(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

fn private_file(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(file)?;
    out.write_all(bytes)
}

/// Written beside, and renamed over the one before.
fn write_card(dir: &Path, card: &Card) -> std::io::Result<()> {
    let new = dir.join(format!("{CARD}.new"));
    let _ = std::fs::remove_file(&new);
    private_file(&new, &serde_json::to_vec(card)?)?;
    std::fs::rename(&new, dir.join(CARD))
}

/// Twelve letters and digits that nobody can guess: not the hash of what they name, nor a number in a row.
fn new_ticket() -> std::io::Result<String> {
    const LETTERS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut random = File::open("/dev/urandom")?;
    let mut ticket = String::new();
    while ticket.len() < text::TICKET {
        let mut b = [0u8; 1];
        random.read_exact(&mut b)?;
        // 252 is the last multiple of 36: each letter is as likely.
        if b[0] < 252 {
            ticket.push(LETTERS[usize::from(b[0]) % 36].into());
        }
    }
    Ok(ticket)
}

/// What was read of a session's folder.
#[derive(Debug)]
struct Found {
    path: String,
    pages: Vec<Page>,
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Folder,
    File,
    Link,
    Other,
}

const NONE: &str = "そのファイルもフォルダーもありません";
const LINK: &str = "シンボリックリンクは出せません。中身のファイルを、セッションのフォルダーの中に置いてください";
const NOT_HTML: &str = "HTML のファイル（.html）か、HTML の入ったフォルダーを渡します";

fn read(folder: &Path, asked: &str) -> Result<Found, String> {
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

fn c_name(name: &OsStr) -> std::io::Result<CString> {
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
fn open_in(folder: &File, name: &OsStr, is_folder: bool) -> std::io::Result<File> {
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
fn read_file(folder: &File, name: &OsStr, most: u64) -> Result<Vec<u8>, Option<std::io::Error>> {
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

type Files = BTreeMap<String, Vec<u8>>;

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

pub fn is_html(file: &str) -> bool {
    let end = file.rsplit('.').next().unwrap_or_default();
    end.eq_ignore_ascii_case("html") || end.eq_ignore_ascii_case("htm")
}

#[cfg(test)]
mod tests;
