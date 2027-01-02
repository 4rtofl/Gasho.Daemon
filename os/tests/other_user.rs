// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Another user of the same machine opens neither what gasho-daemon keeps for itself (its registration) nor the named
// pipes its connections are made of (4rtofl/Gasho.Daemon#640, condition 9). CI makes the user for its run
// (.github/workflows/ci.yml) and gives its name and password: this takes its place to open them. Without them, it checks
// nothing.
#![cfg(windows)]

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use gasho_os::fs::{self, OpenPrivate};
use gasho_os::ipc::blocking::{LocalListener, LocalStream};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT, LogonUserW, RevertToSelf,
};

/// Runs `f` as the user `who`, on this thread.
fn as_user<T>(who: &OwnedHandle, f: impl FnOnce() -> T) -> T {
    // SAFETY: a token of a user who signed in; the thread is itself again before anything else.
    unsafe {
        assert_ne!(ImpersonateLoggedOnUser(who.as_raw_handle()), 0);
        let r = f();
        assert_ne!(RevertToSelf(), 0);
        r
    }
}

fn sign_in(name: &str, password: &str) -> OwnedHandle {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut token = null_mut();
    // SAFETY: the texts end with a 0, and the token is owned after.
    let ok = unsafe {
        LogonUserW(
            wide(name).as_ptr(),
            wide(".").as_ptr(),
            wide(password).as_ptr(),
            LOGON32_LOGON_NETWORK,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    // SAFETY: as above.
    unsafe { OwnedHandle::from_raw_handle(token) }
}

#[test]
fn another_user_of_the_machine_is_refused() {
    let (Ok(name), Ok(password)) = (std::env::var("GASHO_OTHER_USER"), std::env::var("GASHO_OTHER_PASSWORD")) else {
        assert!(std::env::var_os("CI").is_none(), "CI makes another user");
        return;
    };
    let other = sign_in(&name, &password);
    // Where everybody may read what is made.
    let public = std::env::var_os("ProgramData").unwrap();
    let dir = tempfile::Builder::new().prefix("gasho-").tempdir_in(public).unwrap();
    let read = |f: &Path| as_user(&other, || std::fs::read(f).map_err(|e| e.kind()));
    let denied = Err(io::ErrorKind::PermissionDenied);

    let open = dir.path().join("open");
    std::fs::write(&open, "x").unwrap();
    assert_eq!(
        read(&open),
        Ok(b"x".to_vec()),
        "what nothing was done to is read by all"
    );
    // A file is as private as the folder it is made in.
    let folder = dir.path().join("folder");
    fs::create_private_dir_all(&folder).unwrap();
    let made = folder.join("made.json");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .private()
        .open(&made)
        .unwrap();
    assert_eq!(read(&made), denied);
    fs::make_private(&open).unwrap();
    assert_eq!(read(&open), denied);

    // Or it is private by itself, wherever it is made.
    let alone = dir.path().join("alone");
    drop(fs::create_private_file(&alone).unwrap());
    assert_eq!(read(&alone), denied);
    // A folder of theirs, though it lets in this user alone: they may let themselves in again.
    let theirs = dir.path().join("theirs");
    as_user(&other, || fs::create_private_dir(&theirs)).unwrap();
    assert!(fs::is_private(&theirs).unwrap());
    let e = fs::hold_private_dir(&theirs).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");

    // The file that names the pipe is refused, and so is the pipe itself to one who knows its name.
    let socket = dir.path().join("a.sock");
    let listener = LocalListener::bind(&socket).unwrap();
    let e = as_user(&other, || LocalStream::connect(&socket).err().unwrap());
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    let pipe = std::fs::read_to_string(&socket).unwrap();
    let open = |name: &str| std::fs::OpenOptions::new().read(true).write(true).open(name).map(drop);
    let e = as_user(&other, || open(pipe.trim()).err().unwrap());
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{pipe}");
    // It is there, for this user.
    open(pipe.trim()).unwrap();
    drop(listener);
}
