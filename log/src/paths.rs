// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Where a program's log is, unless it is told another folder.
use std::fs::File;
use std::path::PathBuf;

/// The folder of the log of `app` (gasho-daemon, gasho-senju, …) on this machine:
///
/// - Linux: `${XDG_STATE_HOME:-~/.local/state}/gasho/logs/<app>`
/// - macOS: `~/Library/Logs/gasho/<app>`
/// - Windows: `%LOCALAPPDATA%\gasho\logs\<app>`
/// - iOS: `Library/Application Support/logs` in the app's container
///
/// None on Android, where the app says it, and where the home folder is not known.
pub fn default_dir(app: &str) -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    dir_on(std::env::consts::OS, app, var)
}

fn dir_on(os: &str, app: &str, var: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    match os {
        "macos" => Some(var("HOME")?.join("Library/Logs/gasho").join(app)),
        "ios" => Some(var("HOME")?.join("Library/Application Support/logs")),
        "windows" => Some(var("LOCALAPPDATA")?.join("gasho").join("logs").join(app)),
        "android" => None,
        _ => {
            let state = var("XDG_STATE_HOME").or_else(|| Some(var("HOME")?.join(".local/state")))?;
            Some(state.join("gasho/logs").join(app))
        }
    }
}

/// Whether the standard output is a plain file, as launchd's is: what is written to it stays, and nothing removes it.
pub fn stdout_is_file() -> bool {
    #[cfg(unix)]
    let out = std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned();
    #[cfg(windows)]
    let out = std::os::windows::io::AsHandle::as_handle(&std::io::stdout()).try_clone_to_owned();
    #[cfg(any(unix, windows))]
    {
        out.is_ok_and(|o| is_plain(&File::from(o)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Whether what is written to `out` goes to a plain file.
#[cfg(unix)]
fn is_plain(out: &File) -> bool {
    out.metadata().is_ok_and(|m| m.is_file())
}

/// Whether what is written to `out` goes to a plain file. Windows gives a pipe the information of a file, so it is asked
/// what the handle is of.
#[cfg(windows)]
#[allow(unsafe_code)]
fn is_plain(out: &File) -> bool {
    use std::os::windows::io::AsRawHandle;

    const FILE_TYPE_DISK: u32 = 1;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(file: *mut std::ffi::c_void) -> u32;
    }
    // SAFETY: the handle is open while `out` is borrowed, and is only asked about.
    unsafe { GetFileType(out.as_raw_handle()) == FILE_TYPE_DISK }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_own_place() {
        let dir = |os: &str, vars: &[(&str, &str)]| {
            dir_on(os, "gasho-x", |name| {
                vars.iter().find(|(n, _)| *n == name).map(|(_, v)| PathBuf::from(v))
            })
        };
        let home = ("HOME", "/home/a");
        let at = |p: &str| Some(PathBuf::from(p));
        assert_eq!(dir("linux", &[home]), at("/home/a/.local/state/gasho/logs/gasho-x"));
        assert_eq!(
            dir("linux", &[home, ("XDG_STATE_HOME", "/s")]),
            at("/s/gasho/logs/gasho-x")
        );
        assert_eq!(dir("macos", &[home]), at("/home/a/Library/Logs/gasho/gasho-x"));
        assert_eq!(dir("ios", &[home]), at("/home/a/Library/Application Support/logs"));
        let windows = dir("windows", &[("LOCALAPPDATA", "L")]);
        assert_eq!(
            windows,
            Some(PathBuf::from("L").join("gasho").join("logs").join("gasho-x"))
        );
        assert_eq!(dir("android", &[home]), None);
        assert_eq!(dir("linux", &[]), None);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_pipe_is_no_plain_file() {
        let (_read, write) = std::io::pipe().unwrap();
        #[cfg(unix)]
        let pipe = File::from(std::os::fd::OwnedFd::from(write));
        #[cfg(windows)]
        let pipe = File::from(std::os::windows::io::OwnedHandle::from(write));
        assert!(!is_plain(&pipe));
        let dir = tempfile::tempdir().unwrap();
        assert!(is_plain(&File::create(dir.path().join("out")).unwrap()));
    }
}
