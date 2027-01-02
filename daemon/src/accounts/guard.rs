// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What keeps the accounts' logins to the person's user on the working server (4rtofl/Gasho.Epic#497; the threat model is
// docs/accounts.md): the modes of the state folder, of the accounts' folders and of accounts.json, and what of a CLI's
// words may be logged.
use std::path::{Path, PathBuf};

use crate::log;

/// The mode of the state folder and of every folder under accounts/.
const DIR_MODE: u32 = 0o700;
/// The mode of accounts.json and of the API connections' keys.
const FILE_MODE: u32 = 0o600;

/// A file or folder that others than its owner may reach.
#[derive(Debug, PartialEq)]
pub struct TooWide {
    pub path: PathBuf,
    pub mode: u32,
    pub want: u32,
}

/// What of the state folder is wider than it should be: itself, accounts.json, the folders under accounts/ (without
/// following the links to "home", which are the person's own) and the API connections' keys.
pub fn too_wide(state_dir: &Path) -> Vec<TooWide> {
    let mut guarded = vec![
        (state_dir.to_path_buf(), DIR_MODE),
        (state_dir.join("accounts.json"), FILE_MODE),
    ];
    let mut folders = vec![state_dir.join("accounts")];
    while let Some(dir) = folders.pop() {
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            folders.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path()),
            );
        }
        guarded.push((dir, DIR_MODE));
    }
    // The keys of the API connections (api.rs).
    if let Ok(entries) = std::fs::read_dir(state_dir.join("accounts/api-keys")) {
        guarded.extend(
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| (e.path(), FILE_MODE)),
        );
    }
    guarded
        .into_iter()
        .filter_map(|(path, want)| {
            let mode = mode_at(&path)?;
            (mode & !want != 0).then_some(TooWide { path, mode, want })
        })
        .collect()
}

/// The permissions of what is at `path`, as chmod takes them.
#[cfg(unix)]
fn mode_at(path: &Path) -> Option<u32> {
    Some(gasho_os::fs::mode_of(&std::fs::symlink_metadata(path).ok()?) & 0o777)
}

/// Who may open what is at `path`, told as a mode: this user alone, or others too.
#[cfg(windows)]
fn mode_at(path: &Path) -> Option<u32> {
    std::fs::symlink_metadata(path).ok()?;
    Some(if gasho_os::fs::is_private(path).ok()? { 0 } else { 0o077 })
}

/// Narrows what `too_wide` finds, at each start of gasho-daemon (one installed before the modes were kept, or a folder
/// made by another program), and logs each. What it cannot narrow (a folder of another user) `gasho-daemon doctor`
/// tells.
pub fn narrow(state_dir: &Path) {
    for w in too_wide(state_dir) {
        let narrowed = match w.want {
            DIR_MODE if w.path == state_dir => crate::config::close_state_dir(&w.path),
            DIR_MODE => gasho_os::fs::make_private_dir(&w.path),
            _ => gasho_os::fs::make_private(&w.path),
        };
        match narrowed {
            Ok(()) => log!("{} was {:o}; it is {:o} now", w.path.display(), w.mode, w.want),
            Err(e) => log!(
                "{} is {:o} and cannot be made {:o} {e}",
                w.path.display(),
                w.mode,
                w.want
            ),
        }
    }
}

/// `text` as it may be logged: what a CLI says while logging in, out or reading its state can hold the login's URL, whose
/// query carries its state and challenge, and codes. A URL keeps its scheme, host and path; a word that looks like a code
/// (see `code_like`) becomes "…".
pub fn redacted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest
                .find(|c: char| c.is_whitespace() || c.is_control() || "\"'<>()[]{}`".contains(c))
                .unwrap_or(rest.len());
            let url = &rest[..end];
            match url.find(['?', '#']) {
                Some(at) => {
                    out.push_str(&url[..at]);
                    out.push_str("?…");
                }
                None => out.push_str(url),
            }
            rest = &rest[end..];
        } else if is_word(c) {
            let mut end = 0;
            for (i, c) in rest.char_indices() {
                if !is_word(c) || (i > 0 && (rest[i..].starts_with("https://") || rest[i..].starts_with("http://"))) {
                    break;
                }
                end = i + c.len_utf8();
            }
            // A word that ends a sentence keeps its full stop.
            let word = match rest[..end].trim_end_matches('.') {
                "" => &rest[..end],
                w => w,
            };
            out.push_str(if code_like(word) { "…" } else { word });
            rest = &rest[word.len()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-+/=.~%".contains(c)
}

/// A word that may be a code or a token: a long one (20 characters or more), one of letters and digits (8 or more), six
/// digits or more, or groups of capitals and digits joined by "-" (Codex's device code, ABCD-EFGH).
fn code_like(w: &str) -> bool {
    let digits = w.bytes().any(|b| b.is_ascii_digit());
    let letters = w.bytes().any(|b| b.is_ascii_alphabetic());
    let groups: Vec<&str> = w.split('-').collect();
    w.len() >= 20
        || (w.len() >= 8 && digits && letters)
        || (w.len() >= 6 && w.bytes().all(|b| b.is_ascii_digit()))
        || (groups.len() >= 2
            && groups
                .iter()
                .all(|g| g.len() >= 4 && g.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_logged_line_keeps_a_urls_host_and_path_and_hides_its_query_and_codes() {
        assert_eq!(
            redacted("visit https://claude.ai/oauth/authorize?code=true&state=abc&code_challenge=xyz then"),
            "visit https://claude.ai/oauth/authorize?… then"
        );
        assert_eq!(
            redacted("url=https://auth.openai.com/codex/device#frag"),
            "url=https://auth.openai.com/codex/device?…"
        );
        assert_eq!(redacted("see https://example.com/a/b."), "see https://example.com/a/b.");
        // Codes: Claude Code's (code#state), Codex's device code, a one-time number, a token.
        assert_eq!(
            redacted("Paste code here if prompted > Xq3vT9kLm2Pn8RsW4yZa#Bc7dE1fG2hJ3kL4mN5p"),
            "Paste code here if prompted > …#…"
        );
        assert_eq!(redacted("enter ABCD-1234 or ABCD-EFGHI"), "enter … or …");
        assert_eq!(redacted("code 493817."), "code ….");
        assert_eq!(redacted("Waiting... ."), "Waiting... .");
        assert_eq!(
            redacted(r#"{"loginId":"0f8fad5b-d9cb-469f-a165-70867728950e","userCode":"WXYZ-9876"}"#),
            r#"{"loginId":"…","userCode":"…"}"#
        );
        assert_eq!(redacted("token sk-ant-oat01-abcdefghijklmnop"), "token …");
        // What tells why stays.
        assert_eq!(
            redacted("OAuth error: invalid_grant (400) in 2.1.339"),
            "OAuth error: invalid_grant (400) in 2.1.339"
        );
        assert_eq!(
            redacted("ログインできませんでした: Invalid code"),
            "ログインできませんでした: Invalid code"
        );
    }

    #[test]
    fn the_state_folder_and_the_accounts_folders_are_kept_to_their_owner_and_accounts_json_to_reading_and_writing() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let account = state.join("accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&account).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&home, account.join("projects")).unwrap();
        std::fs::write(state.join("accounts.json"), "{}").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let set = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        for p in [
            &state,
            &state.join("accounts"),
            &state.join("accounts/claude"),
            &account,
        ] {
            set(p, 0o755);
        }
        set(&state.join("accounts.json"), 0o644);
        set(&home, 0o755);

        assert_eq!(too_wide(&state).len(), 5);
        narrow(&state);
        assert_eq!(too_wide(&state), []);
        for p in [
            &state,
            &state.join("accounts"),
            &state.join("accounts/claude"),
            &account,
        ] {
            assert_eq!(mode(p), 0o700, "{}", p.display());
        }
        assert_eq!(mode(&state.join("accounts.json")), 0o600);
        // What a link points to is the person's: left as it is.
        assert_eq!(mode(&home), 0o755);
        // Narrower than asked is narrow enough.
        set(&state.join("accounts.json"), 0o400);
        assert_eq!(too_wide(&state), []);
    }
}
