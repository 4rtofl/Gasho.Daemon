// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Who may open what: a DACL that names this user and the system (SYSTEM, which backs up and indexes), and nobody else.
// It is protected: the folder above adds nobody. An administrator can take any file all the same, as root can.
use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_OWNER,
    TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenOwner, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{done, owned, text_of, wide};

/// Frees what the system allocated for a caller with LocalAlloc.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: allocated by the system for us to free so, and freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// The text the system allocated at `p`, which is freed.
fn take_text(p: *mut u16) -> String {
    let _free = Local(p.cast());
    let mut len = 0;
    // SAFETY: a text of the system ends with a 0.
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        text_of(std::slice::from_raw_parts(p, len))
    }
}

/// What this process's token says of `class`, in a buffer aligned for it.
fn token(class: i32) -> io::Result<Vec<u64>> {
    let mut handle = null_mut();
    // SAFETY: the handle is written, and owned after.
    done(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) })?;
    let handle = owned(handle)?;
    let mut buf = vec![0u64; 64];
    let mut len = 0;
    // SAFETY: the buffer is as long as said.
    done(unsafe {
        GetTokenInformation(
            handle.as_raw_handle(),
            class,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut len,
        )
    })?;
    Ok(buf)
}

/// This user's SID ("S-1-5-21-…").
pub fn user() -> io::Result<&'static str> {
    static USER: OnceLock<String> = OnceLock::new();
    if let Some(u) = USER.get() {
        return Ok(u);
    }
    let buf = token(TokenUser)?;
    // SAFETY: GetTokenInformation wrote a TOKEN_USER, whose SID is in the buffer too.
    let sid = unsafe { sid_text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid) }?;
    Ok(USER.get_or_init(|| sid))
}

/// A SID as text ("S-1-5-…").
///
/// # Safety
/// `sid` is one the system wrote, and lives through the call.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: as the caller says.
    done(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
    Ok(take_text(text))
}

/// Whether this process has an administrator's rights (it was started "as administrator").
pub fn is_elevated() -> bool {
    // SAFETY: GetTokenInformation wrote a TOKEN_ELEVATION.
    token(TokenElevation).is_ok_and(|b| unsafe { (*b.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated } != 0)
}

/// What is made with these attributes is this user's alone.
pub struct Private {
    _descriptor: Local,
    attributes: SECURITY_ATTRIBUTES,
}

// SAFETY: memory that nothing changes once made.
unsafe impl Send for Private {}
// SAFETY: as above.
unsafe impl Sync for Private {}

impl Private {
    fn of(sddl: &str) -> io::Result<Private> {
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the text ends with a 0, and the descriptor is written.
        done(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        })?;
        Ok(Private {
            _descriptor: Local(sd),
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
        })
    }

    /// For a file, or what is no file (a pipe, an event).
    pub fn file() -> io::Result<Private> {
        Private::of(&format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", user()?))
    }

    /// For a folder: what is made in it is this user's alone too.
    pub fn folder() -> io::Result<Private> {
        Private::of(&format!("D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)", user()?))
    }

    /// For a pipe or an event.
    pub fn object() -> io::Result<Private> {
        Private::of(&format!("D:P(A;;GA;;;{})(A;;GA;;;SY)", user()?))
    }

    pub fn attributes(&self) -> *const SECURITY_ATTRIBUTES {
        &self.attributes
    }

    fn dacl(&self) -> io::Result<*mut ACL> {
        let (mut present, mut acl, mut defaulted) = (0, null_mut(), 0);
        // SAFETY: a descriptor the system made.
        done(unsafe {
            GetSecurityDescriptorDacl(
                self.attributes.lpSecurityDescriptor,
                &mut present,
                &mut acl,
                &mut defaulted,
            )
        })?;
        Ok(acl)
    }

    /// Puts it on the file or the folder at `path`, in place of what it has.
    pub fn put_on(&self, path: &Path) -> io::Result<()> {
        let acl = self.dacl()?;
        // SAFETY: the path ends with a 0, and the list lives as long as self.
        let r = unsafe {
            SetNamedSecurityInfoW(
                wide(path).as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(r as i32))
        }
    }
}

/// `what` (the owner, the DACL) of the file or the folder at `path`, as SDDL.
fn sddl_of(path: &Path, what: u32) -> io::Result<String> {
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the path ends with a 0, and the descriptor is written.
    let r = unsafe {
        GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            what,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r as i32));
    }
    let _free = Local(sd);
    let mut text = null_mut();
    // SAFETY: the descriptor the system just gave.
    done(unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, what, &mut text, null_mut())
    })?;
    Ok(take_text(text))
}

/// Whether the DACL `sddl` lets in nobody but `user`, the system and the administrators (who can take any file).
fn lets_only(sddl: &str, user: &str) -> bool {
    let Some(list) = sddl.strip_prefix("D:") else {
        return false;
    };
    // No list at all lets everybody in.
    if list.starts_with("NO_ACCESS_CONTROL") {
        return false;
    }
    list.split('(').skip(1).all(|ace| {
        let fields: Vec<&str> = ace.trim_end_matches(')').split(';').collect();
        let who = fields.get(5).copied().unwrap_or_default();
        // The administrator that Windows comes with is written by a name of its own.
        let own = who == user || (who == "LA" && user.ends_with("-500"));
        fields[0].starts_with('D') || own || ["SY", "BA", "S-1-5-18", "S-1-5-32-544"].contains(&who)
    })
}

/// Whether nobody but this user (and the system, and the administrators) may open what is at `path`.
pub fn is_private(path: &Path) -> io::Result<bool> {
    Ok(lets_only(&sddl_of(path, DACL_SECURITY_INFORMATION)?, user()?))
}

/// Whether `path` is this user's own: theirs, or of whom Windows makes what they make the property of (the
/// administrators, for one of them).
pub fn is_own(path: &Path) -> io::Result<bool> {
    let (mut owner, mut sd): (PSID, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: the path ends with a 0, and the owner is in the descriptor, which is written.
    let r = unsafe {
        GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r as i32));
    }
    let _free = Local(sd);
    // SAFETY: in the descriptor, which lives to the end.
    let owner = unsafe { sid_text(owner) }?;
    let buf = token(TokenOwner)?;
    // SAFETY: GetTokenInformation wrote a TOKEN_OWNER, whose SID is in the buffer too.
    let makes = unsafe { sid_text((*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner) }?;
    Ok(owner == user()? || owner == makes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_lets_in_another_is_not_private() {
        let me = "S-1-5-21-1-2-3-1001";
        assert!(lets_only("D:P(A;;FA;;;S-1-5-21-1-2-3-1001)(A;;FA;;;SY)", me));
        assert!(lets_only(
            "D:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;FA;;;S-1-5-21-1-2-3-1001)",
            me
        ));
        assert!(lets_only("D:(D;;FA;;;WD)(A;;FA;;;S-1-5-21-1-2-3-1001)", me));
        for other in [
            "D:P(A;;FA;;;S-1-5-21-1-2-3-1001)(A;;FR;;;BU)",
            "D:(A;;FR;;;S-1-5-21-1-2-3-1002)",
            "D:(A;;FA;;;WD)",
            "D:NO_ACCESS_CONTROL",
            "",
        ] {
            assert!(!lets_only(other, me), "{other}");
        }
    }
}
