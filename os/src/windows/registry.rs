// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What is set for this user in the registry (HKEY_CURRENT_USER): what starts when they sign in, and their PATH. No
// right of an administrator's is needed.
use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

use super::{text_of, wide};

/// What starts when this user signs in.
pub const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// This user's environment.
pub const ENVIRONMENT: &str = "Environment";

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: an open key, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn ok(r: u32) -> io::Result<()> {
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(r as i32))
    }
}

/// The text `name` of the key `key` of this user, and whether it has %NAMES% to fill in.
pub fn read(key: &str, name: &str) -> io::Result<Option<(String, bool)>> {
    let mut h = null_mut();
    // SAFETY: the texts end with a 0; what is opened is closed.
    let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(key).as_ptr(), 0, KEY_READ, &mut h) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    ok(r)?;
    let h = Key(h);
    let name = wide(name);
    let (mut kind, mut len) = (0, 0);
    // SAFETY: asks for the length alone.
    let r = unsafe { RegQueryValueExW(h.0, name.as_ptr(), null(), &mut kind, null_mut(), &mut len) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    ok(r)?;
    if kind != REG_SZ && kind != REG_EXPAND_SZ {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0u16; len as usize / 2 + 1];
    // SAFETY: the buffer is as long as said, and one more.
    ok(unsafe { RegQueryValueExW(h.0, name.as_ptr(), null(), &mut kind, buf.as_mut_ptr().cast(), &mut len) })?;
    Ok(Some((text_of(&buf), kind == REG_EXPAND_SZ)))
}

/// Sets the text `name` of the key `key` of this user.
pub fn write(key: &str, name: &str, text: &str, expand: bool) -> io::Result<()> {
    let mut h = null_mut();
    // SAFETY: the texts end with a 0; what is opened is closed.
    ok(unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut h,
            null_mut(),
        )
    })?;
    let h = Key(h);
    let data = wide(text);
    let kind = if expand { REG_EXPAND_SZ } else { REG_SZ };
    // SAFETY: the data is as long as said, with its 0.
    ok(unsafe {
        RegSetValueExW(
            h.0,
            wide(name).as_ptr(),
            0,
            kind,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    })
}

/// Removes the text `name` of the key `key` of this user; one that is not there is fine.
pub fn remove(key: &str, name: &str) -> io::Result<()> {
    let mut h = null_mut();
    // SAFETY: as in read.
    let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(key).as_ptr(), 0, KEY_SET_VALUE, &mut h) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    ok(r)?;
    let h = Key(h);
    // SAFETY: as above.
    match unsafe { RegDeleteValueW(h.0, wide(name).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        r => ok(r),
    }
}

/// Tells the programs that run that the environment changed: a terminal opened from now on has it.
pub fn environment_changed() {
    let what = wide(ENVIRONMENT);
    let mut answer = 0;
    // SAFETY: the text lives through the call, which waits at most 5 s for a program.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0 as WPARAM,
            what.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            5000,
            &mut answer,
        )
    };
}
