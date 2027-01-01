// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Making one of the rows of Claude Code's accounts that are one account (4rtofl/Gasho.Epic#2156): a gasho-daemon before
// 4rtofl/Gasho.Epic#1446 added a row for each login, and "home" can be logged in to any account from a terminal. Kept is
// "home", else the default, else the row added first. The sessions go to it first (asleep/merge.rs); only a row that
// nothing uses comes here to its end (finish_merge).
//
// Nothing here can be asked for again once it is lost, so whatever cannot be told or done leaves the rows as they are:
// - Whose login a row has is read from its .claude.json each time (again.rs), never taken from what accounts.json kept.
// - The one kept is asked for its login just before.
// - The CLI is not asked to log out: whether that would end the login of the one kept too is not known.
// - What the row's folder holds of its own goes to the one kept before the folder is taken away. Links are not followed.
//
// Where gasho-daemon stops on the way, the row is listed and gone on with, or it is not and accounts.json says into which
// one it went (SavedAgent::merged): its folder is then seen to at the next start (clear_merged), and its id, which a
// screen or a setting may still have, leads to the one kept while that is the same account.
use std::os::unix::fs::{MetadataExt, symlink};

use super::again::Identity;
use super::*;

/// Where a row went that was made one with another, and the ids of the account they were both logged in to.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Merged {
    pub into: String,
    pub identity: Identity,
}

/// The rows that wait to be made one with another: the sessions that use them have not all gone yet.
#[derive(Default)]
pub(super) struct Waiting {
    /// The one each goes to.
    into: HashMap<String, String>,
    /// Those being taken away now: nothing starts with them any more, whatever can be told of them.
    closed: HashSet<String>,
}

/// Whether `claude auth status --json` says that the account is logged in with claude.ai: what .claude.json says of an
/// account is of that login only.
pub(super) fn signed_in_with_claude_ai(stdout: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(stdout) else {
        return false;
    };
    let with = v.get("authMethod").and_then(Value::as_str);
    v.get("loggedIn") == Some(&Value::Bool(true)) && with.is_none_or(|w| w == "claude.ai")
}

fn io_error(why: &str) -> std::io::Error {
    std::io::Error::other(why.to_string())
}

fn is_there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// The names in the folder `p`, read before any of them is moved.
fn names_in(p: &Path) -> std::io::Result<Vec<std::ffi::OsString>> {
    std::fs::read_dir(p)?.map(|e| Ok(e?.file_name())).collect()
}

fn private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

/// Moves what a row's folder holds of its own.
struct Moving {
    /// The row's folder.
    row: PathBuf,
    /// The same, without links.
    real: PathBuf,
    /// The folder of "home", which the row's links lead to.
    home: PathBuf,
    /// The folder of the one kept.
    keep: PathBuf,
    /// Where what cannot go there is kept.
    aside: PathBuf,
}

impl Moving {
    /// Moves everything but the login, which goes with the folder, and the links to "home". `.claude.json` is left
    /// unless `last`: it tells whose the row is.
    fn all(&self, last: bool) -> std::io::Result<()> {
        // Said now, while nothing has changed.
        private_dir(&self.aside)?;
        for name in names_in(&self.row)? {
            let from = self.row.join(&name);
            let text = name.to_string_lossy();
            if text.starts_with(".credentials.json") || (text == ".claude.json" && !last) {
                continue;
            }
            if std::fs::read_link(&from).is_ok_and(|to| to == self.home.join(&name)) {
                continue;
            }
            // What the CLI keeps for the one folder (its .claude.json, its locks) would change how the one kept runs.
            if text.starts_with('.') {
                self.put_aside(&from, &self.aside.join(&name))?;
            } else {
                self.place(&from, &self.keep.join(&name), &self.aside.join(&name))?;
            }
        }
        Ok(())
    }

    /// Whether `p` leads into the row's folder: what is moved there would be taken away with it.
    fn leads_back(&self, p: &Path) -> bool {
        std::fs::canonicalize(p).is_ok_and(|p| p.starts_with(&self.real))
    }

    /// Moves `from` to `to`; what has the name there already stays, and `from` goes to `aside`.
    fn place(&self, from: &Path, to: &Path, aside: &Path) -> std::io::Result<()> {
        if self.leads_back(to) || to.parent().is_none_or(|p| self.leads_back(p)) {
            return Err(io_error("the folder of the account kept leads into the one that goes"));
        }
        if !is_there(to) {
            return self.move_new(from, to);
        }
        // Linked there before gasho-daemon stopped (move_new).
        if same_file(from, to) {
            return std::fs::remove_file(from);
        }
        let is_dir = std::fs::symlink_metadata(from)?.is_dir();
        if !is_dir || !std::fs::metadata(to).is_ok_and(|m| m.is_dir()) {
            return self.put_aside(from, aside);
        }
        for name in names_in(from)? {
            self.place(&from.join(&name), &to.join(&name), &aside.join(&name))?;
        }
        std::fs::remove_dir(from)
    }

    /// Moves `from` to `to`, or beside it under a name with a number.
    fn put_aside(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if let Some(parent) = to.parent() {
            private_dir(parent)?;
        }
        let name = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for n in 1..10_000 {
            let to = match n {
                1 => to.to_path_buf(),
                n => to.with_file_name(format!("{name}.{n}")),
            };
            if !is_there(&to) {
                return self.move_new(from, &to);
            }
            if same_file(from, &to) {
                return std::fs::remove_file(from);
            }
        }
        Err(io_error("too many files of one name"))
    }

    /// Moves `from` to `to`, where nothing is, without ever writing over what comes there meanwhile.
    fn move_new(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let m = std::fs::symlink_metadata(from)?;
        if m.is_symlink() {
            symlink(self.target_of(from)?, to)?;
            return std::fs::remove_file(from);
        }
        if m.is_dir() {
            // Not over a folder either: it fails unless that is empty.
            match std::fs::rename(from, to) {
                Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {}
                done => return done,
            }
            std::fs::DirBuilder::new()
                .mode(m.permissions().mode() & 0o7777)
                .create(to)?;
            for name in names_in(from)? {
                self.move_new(&from.join(&name), &to.join(&name))?;
            }
            return std::fs::remove_dir(from);
        }
        if !m.is_file() {
            // A socket or a pipe holds nothing.
            return std::fs::remove_file(from);
        }
        match std::fs::hard_link(from, to) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(e),
            // Another file system, or one without links.
            Err(_) => copy_new(from, to, &m)?,
        }
        std::fs::remove_file(from)
    }

    /// Where the link `from` leads, as it can be written elsewhere: one relative to a place outside the row's folder in
    /// full.
    fn target_of(&self, from: &Path) -> std::io::Result<PathBuf> {
        let target = std::fs::read_link(from)?;
        if target.is_relative()
            && let Ok(real) = std::fs::canonicalize(from)
            && !real.starts_with(&self.real)
        {
            return Ok(real);
        }
        Ok(target)
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let of = |p: &Path| {
        let m = std::fs::symlink_metadata(p).ok().filter(|m| m.is_file())?;
        Some((m.dev(), m.ino()))
    };
    of(a).is_some_and(|a| Some(a) == of(b))
}

/// Copies the file `from` to `to`, where nothing is: under a name of its own first, so that `to` is never half of it.
fn copy_new(from: &Path, to: &Path, m: &std::fs::Metadata) -> std::io::Result<()> {
    let tmp = to.with_file_name(format!(".gasho-{}.tmp", random_uuid()));
    let done = (|| {
        std::fs::copy(from, &tmp)?;
        let f = std::fs::File::open(&tmp)?;
        if let Ok(at) = m.modified() {
            let _ = f.set_modified(at);
        }
        f.sync_all()?;
        match std::fs::hard_link(&tmp, to) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
            Ok(()) => Ok(()),
            // Without links: only where nothing is.
            Err(_) if is_there(to) => Err(std::io::ErrorKind::AlreadyExists.into()),
            Err(_) => std::fs::rename(&tmp, to),
        }
    })();
    let _ = std::fs::remove_file(&tmp);
    done
}

impl Accounts {
    /// Where what a row had, and the one kept could not take, is kept: not in ~/.claude, which people share as their
    /// dotfiles. A .claude.json may hold what the MCP servers are given.
    fn aside(&self, row: &str) -> PathBuf {
        self.o.state_dir.join("accounts").join("merged").join(row)
    }

    fn moving(&self, row: &str, keep: &str) -> std::io::Result<Moving> {
        let dir = self.dir(Agent::Claude, row);
        Ok(Moving {
            real: std::fs::canonicalize(&dir)?,
            row: dir,
            home: self.home_dir(Agent::Claude),
            keep: self.dir(Agent::Claude, keep),
            aside: self.aside(row),
        })
    }

    /// The rows logged in to an account of Claude Code (not the API connections), "home" first, then the default, then
    /// the others as they were added.
    fn rows_to_keep(&self) -> Vec<String> {
        let saved = self.saved.lock().unwrap();
        let a = &saved.claude;
        let added = |id: &&String| **id != a.default && !a.api.contains_key(*id);
        let default = Some(&a.default).filter(|d| *d != HOME);
        std::iter::once(HOME.to_string())
            .chain(default.cloned())
            .chain(a.accounts.iter().filter(added).cloned())
            .collect()
    }

    async fn has_claude_ai_login(&self, id: &str) -> bool {
        let env = self.env(Agent::Claude, id);
        let args = ["auth", "status", "--json"];
        match command(&self.o.claude_bin, &args, &env, COMMAND_TIMEOUT).await {
            Ok(out) => signed_in_with_claude_ai(&out),
            Err(_) => false,
        }
    }

    /// The rows that are the account of another, each with the one to keep, as they can be told now. Until this is asked
    /// again, what would start with one of them starts with the one to keep (`kept`).
    pub async fn same_claude_accounts(&self) -> Vec<(String, String)> {
        let mut groups: Vec<(Identity, Vec<String>)> = Vec::new();
        for id in self.rows_to_keep() {
            let Some(identity) = self.claude_identity(&id) else {
                continue;
            };
            match groups.iter_mut().find(|(i, _)| *i == identity) {
                Some((_, rows)) => rows.push(id),
                None => groups.push((identity, vec![id])),
            }
        }
        let mut same = Vec::new();
        for (_, rows) in groups {
            if let [keep, others @ ..] = rows.as_slice()
                && !others.is_empty()
                && self.has_claude_ai_login(keep).await
            {
                same.extend(others.iter().map(|row| (row.clone(), keep.clone())));
            }
        }
        self.waiting.lock().unwrap().into = same.iter().cloned().collect();
        same
    }

    /// The account of Claude Code to use where `id` is asked for: the one it waits to be made one with, or went to,
    /// while that is still the same account; else `id`.
    pub fn kept(&self, id: &str) -> String {
        let (waits, closed) = {
            let w = self.waiting.lock().unwrap();
            (w.into.get(id).cloned(), w.closed.contains(id))
        };
        if let Some(keep) = waits.filter(|_| self.has(Agent::Claude, id)) {
            let logged_out = self
                .states
                .lock()
                .unwrap()
                .get(&(Agent::Claude, keep.clone()))
                .is_some_and(|s| s.status == AgentStatus::LoginRequired);
            let same = || {
                let own = self.claude_identity(id);
                own.is_some() && own == self.claude_identity(&keep)
            };
            return if closed || (self.has(Agent::Claude, &keep) && !logged_out && same()) {
                keep
            } else {
                id.to_string()
            };
        }
        self.went_to(id).unwrap_or_else(|| id.to_string())
    }

    /// Where the row `id`, which is no longer listed, went. None once another account is logged in there.
    fn went_to(&self, id: &str) -> Option<String> {
        let merged = self.saved.lock().unwrap().claude.merged.get(id).cloned()?;
        let there = !self.has(Agent::Claude, id) && self.has(Agent::Claude, &merged.into);
        (there && self.claude_identity(&merged.into) == Some(merged.identity)).then_some(merged.into)
    }

    /// The rows gone, each with the one it went to (see went_to).
    pub fn merged(&self) -> Vec<(String, String)> {
        let gone: Vec<String> = self.saved.lock().unwrap().claude.merged.keys().cloned().collect();
        gone.into_iter()
            .filter_map(|id| self.went_to(&id).map(|into| (id, into)))
            .collect()
    }

    /// Lets nothing start with `row` any more, for finish_merge, or again when that is not to be.
    pub fn close(&self, row: &str, closed: bool) {
        let mut w = self.waiting.lock().unwrap();
        if closed {
            w.closed.insert(row.to_string());
        } else {
            w.closed.remove(row);
        }
    }

    /// Whether the person trusted the folder `cwd` with Claude Code's account `id`: its .claude.json says so of the
    /// folder, or of the repository it is a worktree of.
    pub fn trusted_folder(&self, id: &str, cwd: &Path) -> bool {
        let Ok(Some(own)) = json_object(&self.claude_json(id)) else {
            return false;
        };
        let said = |folder: &Path| {
            let of = |p: &str| own.get("projects")?.get(p)?.get("hasTrustDialogAccepted")?.as_bool();
            folder.to_str().and_then(of) == Some(true)
        };
        let real = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        said(cwd) || said(&real) || memory::repository_of_worktree(&real).is_some_and(|r| said(&r))
    }

    /// Takes the row `row` away, which nothing uses any more, as the account of `keep`: what its folder holds of its own
    /// goes to that first. When it fails, the row is there as it was, but for the files that went.
    pub async fn finish_merge(&self, row: &str, keep: &str) -> Result<(), String> {
        // Neither a login nor a logout, nor a reading of the models, uses its folder meanwhile.
        let _arranging = self.arranging.lock().await;
        let _reading = self.catalog_reading.lock().await;
        let identity = self.mergeable(row, keep)?;
        if !self.has_claude_ai_login(keep).await {
            return Err(format!("{keep} is not logged in"));
        }
        if keep != HOME {
            self.link_home(Agent::Claude, &self.dir(Agent::Claude, keep))
                .map_err(|e| format!("cannot link the folder of {keep} {e}"))?;
        }
        let moved = |last: bool| {
            let moving = self.moving(row, keep);
            async move {
                tokio::task::spawn_blocking(move || moving?.all(last))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    .map_err(|e| format!("cannot move the files of {row} {e}"))
            }
        };
        moved(false).await?;
        // That may have taken a while.
        if self.mergeable(row, keep)? != identity {
            return Err(format!("{keep} is another account now"));
        }
        let names = self.folder_names(Agent::Claude, row);
        let mut before = None;
        let saved = self
            .save(|s| {
                let a = &mut s.claude;
                before = Some(a.clone());
                if a.default == row {
                    a.default = keep.to_string();
                }
                a.accounts.retain(|i| i != row);
                a.cvp.remove(row);
                a.identities.remove(row);
                a.names.remove(row);
                for m in a.merged.values_mut() {
                    if m.into == row && m.identity == identity {
                        m.into = keep.to_string();
                    }
                }
                let into = keep.to_string();
                a.merged.insert(row.to_string(), Merged { into, identity });
            })
            .await;
        if let Err(e) = saved {
            // As accounts.json still says.
            if let Some(before) = before {
                self.saved.lock().unwrap().claude = before;
            }
            return Err(e);
        }
        // From here it is gone: what is left of its folder is seen to at the next start.
        match moved(true).await {
            Ok(()) => self.remove_folder(row).await,
            Err(e) => log!("{e}; its folder stays until gasho-daemon starts again"),
        }
        for name in &names[1..] {
            let _ = std::fs::remove_file(self.dir(Agent::Claude, name));
        }
        self.waiting.lock().unwrap().into.remove(row);
        self.states.lock().unwrap().remove(&(Agent::Claude, row.to_string()));
        self.catalogs.lock().unwrap().remove(row);
        self.catalog_people.lock().unwrap().remove(row);
        self.catalog_again.lock().unwrap().remove(row);
        log!("the account {row} of Claude Code is now {keep}, which is logged in to the same one");
        self.changed();
        Ok(())
    }

    /// The ids of the account that both `row` and `keep` are logged in to, or why the first is not to be taken away.
    fn mergeable(&self, row: &str, keep: &str) -> Result<Identity, String> {
        let there = |id: &str| self.has(Agent::Claude, id) && !self.is_api(id);
        if row == HOME || row == keep || !there(row) || !there(keep) {
            return Err(format!("{row} cannot be made one with {keep}"));
        }
        if self.default_id(Agent::Claude) == row {
            return Err(format!("{row} is the default"));
        }
        self.claude_identity(row)
            .filter(|i| self.claude_identity(keep).as_ref() == Some(i))
            .ok_or_else(|| format!("{row} and {keep} are not known to be one account"))
    }

    async fn remove_folder(&self, row: &str) {
        let dir = self.dir(Agent::Claude, row);
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            log!("cannot remove {} {e}", dir.display());
        }
    }

    /// As gasho-daemon starts: whether the folder of `row`, which accounts.json does not list, can be taken away. One
    /// made one with another before gasho-daemon stopped keeps its files.
    pub(super) fn clear_merged(&self, row: &str) -> bool {
        let Some(merged) = self.saved.lock().unwrap().claude.merged.get(row).cloned() else {
            return true;
        };
        // A link, one of the names of another's folder.
        if self.dir(Agent::Claude, row).is_symlink() {
            return true;
        }
        let keep = if self.has(Agent::Claude, &merged.into) {
            merged.into.as_str()
        } else {
            HOME
        };
        match self.moving(row, keep).and_then(|m| m.all(true)) {
            Ok(()) => true,
            Err(e) => {
                log!("cannot move the files of {row}; its folder stays {e}");
                false
            }
        }
    }
}

/// The environments of the processes that run, as text or as the system keeps them; an error when they cannot be told.
#[cfg(target_os = "linux")]
fn environments() -> std::io::Result<Vec<Vec<u8>>> {
    Ok(std::fs::read_dir("/proc")?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        // Another user's cannot be read, and does not use the folder: it is this user's alone.
        .filter_map(|e| std::fs::read(e.path().join("environ")).ok())
        .collect())
}

#[cfg(not(target_os = "linux"))]
fn environments() -> std::io::Result<Vec<Vec<u8>>> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-axEww", "-o", "command="])
        .stdin(std::process::Stdio::null())
        .output()?;
    if out.status.success() {
        Ok(vec![out.stdout])
    } else {
        Err(io_error("ps failed"))
    }
}

impl Accounts {
    /// Whether a process runs with the folder of the row `row`: a session, what runs for one, or a Claude Code the
    /// person started with it themselves. Also when that cannot be told.
    pub async fn folder_in_use(&self, row: &str) -> bool {
        let marks: Vec<Vec<u8>> = self
            .folder_names(Agent::Claude, row)
            .iter()
            .map(|name| {
                let dir = self.dir(Agent::Claude, name);
                [
                    Agent::Claude.variable().as_bytes(),
                    b"=",
                    dir.as_os_str().as_encoded_bytes(),
                ]
                .concat()
            })
            .collect();
        let found = tokio::task::spawn_blocking(move || {
            let all = environments()?;
            let has = |env: &Vec<u8>, mark: &Vec<u8>| env.windows(mark.len()).any(|w| w == mark.as_slice());
            Ok::<bool, std::io::Error>(all.iter().any(|env| marks.iter().any(|mark| has(env, mark))))
        })
        .await;
        match found {
            Ok(Ok(used)) => used,
            _ => true,
        }
    }
}
