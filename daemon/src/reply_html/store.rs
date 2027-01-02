// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML that agents put in their replies, as it was when they did: each ticket has a folder of its own with a copy of
// the files, and what says whose it is. A page is drawn from the copy alone, by the names in its list, so that nothing
// a page asks for can name another file.
// How the files are read from the session's folder is in store/read.rs.
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gasho_protocol::{ReplyHtml, ReplyHtmlPagesItem};
use serde::{Deserialize, Serialize};

use super::text;
use crate::log;

#[cfg(unix)]
mod read;

#[cfg(unix)]
use read::read;

/// The most bytes of one page.
pub const PAGE: u64 = 10 * 1024 * 1024;
/// The most bytes that one session keeps.
const SESSION: u64 = 500 * 1024 * 1024;

/// The file in a ticket's folder that says what it is. One without it was cut off as it was made.
const CARD: &str = "ticket.json";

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
    #[cfg(all(test, unix))]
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
    gasho_os::fs::create_private_dir_all(dir)
}

fn private_file(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use gasho_os::fs::OpenPrivate;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .private()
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
    let mut ticket = String::new();
    while ticket.len() < text::TICKET {
        let mut some = [0u8; 32];
        gasho_os::random::fill(&mut some);
        if some == [0; 32] {
            return Err(std::io::Error::other("this machine gave no random numbers"));
        }
        // 252 is the last multiple of 36: each letter is as likely.
        let fair = some.iter().filter(|b| **b < 252);
        let more = fair.map(|b| char::from(LETTERS[usize::from(*b) % 36]));
        ticket.extend(more.take(text::TICKET - ticket.len()));
    }
    Ok(ticket)
}

/// What was read of a session's folder.
#[derive(Debug)]
#[cfg_attr(windows, allow(dead_code))]
struct Found {
    path: String,
    pages: Vec<Page>,
    files: Files,
}

type Files = BTreeMap<String, Vec<u8>>;

/// No Chromium draws here yet (docs/windows.md): nothing is copied that could not be shown.
#[cfg(windows)]
fn read(_: &Path, _: &str) -> Result<Found, String> {
    Err("Windows の working server では、返答に HTML をまだ出せません".into())
}

#[cfg(all(test, unix))]
mod tests;
