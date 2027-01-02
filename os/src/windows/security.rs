// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Who may open what: a DACL that names this user and the system (SYSTEM, which backs up and indexes), and nobody else.
// It is protected: the folder above adds nobody. An administrator can take any file all the same, as root can.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SetFileSecurityW,
    TOKEN_ELEVATION, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenOwner, TokenUser,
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

impl Private {
    /// As `put_on`, on the folder at `path` alone: what is in it keeps what it has, and what is made in it from now on
    /// gets what the folder gives.
    pub fn put_on_alone(&self, path: &Path) -> io::Result<()> {
        // SAFETY: the path ends with a 0, and the descriptor lives as long as self. Unlike SetNamedSecurityInfoW, it
        // passes nothing on to what is in the folder.
        done(unsafe {
            SetFileSecurityW(
                wide(path).as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                self.attributes.lpSecurityDescriptor,
            )
        })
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
    // SAFETY: the descriptor the system just gave.
    unsafe { sddl_in(sd, what) }
}

/// `what` of a descriptor, as SDDL.
///
/// # Safety
/// `sd` is one the system gave, and lives through the call.
unsafe fn sddl_in(sd: PSECURITY_DESCRIPTOR, what: u32) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: as the caller says.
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
        // Some are written by a name of their own: the administrator that Windows comes with, and two that services run as.
        let own = match who {
            "LA" => user.ends_with("-500"),
            "LS" => user == "S-1-5-19",
            "NS" => user == "S-1-5-20",
            _ => who == user,
        };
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
    is_mine(&unsafe { sid_text(owner) }?)
}

/// Whether what is the property of `owner` is this user's own (is_own).
fn is_mine(owner: &str) -> io::Result<bool> {
    let buf = token(TokenOwner)?;
    // SAFETY: GetTokenInformation wrote a TOKEN_OWNER, whose SID is in the buffer too.
    let makes = unsafe { sid_text((*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner) }?;
    Ok(owner == user()? || owner == makes)
}

/// Whether the open file or folder is this user's own, and nobody else may open it (is_own, is_private): of what is open,
/// whatever is at its path by now.
pub fn is_own_alone(file: &File) -> io::Result<bool> {
    let (mut owner, mut sd): (PSID, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
    // SAFETY: an open file, and the owner is in the descriptor, which is written.
    let r = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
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
    // SAFETY: the descriptor the system just gave, which lives to the end, and the owner in it.
    let (owner, list) = unsafe { (sid_text(owner)?, sddl_in(sd, DACL_SECURITY_INFORMATION)?) };
    Ok(is_mine(&owner)? && lets_only(&list, user()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes the folder `dir`, which lets everybody in, and `file` in it.
    fn open_to_all(dir: &Path, file: &str) -> std::path::PathBuf {
        std::fs::create_dir(dir).unwrap();
        Private::of("D:(A;OICI;FA;;;WD)").unwrap().put_on(dir).unwrap();
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        assert!(!is_private(dir).unwrap() && !is_private(&file).unwrap());
        file
    }

    // 4rtofl/Gasho.Epic#1571: a folder the user chose may hold other things.
    #[test]
    fn a_folder_made_private_alone_leaves_what_it_holds_and_is_private_for_what_comes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("chosen");
        let deep = open_to_all(&dir, "theirs/deep.txt");
        crate::fs::make_private_dir_alone(&dir).unwrap();
        assert!(is_private(&dir).unwrap());
        assert!(sddl_of(&dir, DACL_SECURITY_INFORMATION).unwrap().starts_with("D:P"));
        assert!(!is_private(&dir.join("theirs")).unwrap());
        assert!(!is_private(&deep).unwrap());
        let later = dir.join("later");
        std::fs::write(&later, "").unwrap();
        assert!(is_private(&later).unwrap());
    }

    #[test]
    fn a_folder_made_private_with_what_it_holds_leaves_where_its_links_lead() {
        let temp = tempfile::tempdir().unwrap();
        let (dir, elsewhere) = (temp.path().join("own"), temp.path().join("elsewhere"));
        let own = open_to_all(&dir, "own.txt");
        let theirs = open_to_all(&elsewhere, "theirs.txt");
        crate::fs::link_dir(&elsewhere, &dir.join("link")).unwrap();
        crate::fs::make_private_dir(&dir).unwrap();
        assert!(is_private(&dir).unwrap() && is_private(&own).unwrap());
        assert!(!is_private(&elsewhere).unwrap() && !is_private(&theirs).unwrap());
    }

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
    #[test]
    fn a_service_that_a_list_names_by_a_name_of_its_own_is_let_in_only_as_itself() {
        let (local, network) = ("S-1-5-19", "S-1-5-20");
        let others = ["S-1-5-18", "S-1-5-21-1-2-3-500", "S-1-5-80-1-2-3-4-5"];
        for (me, name) in [(local, "LS"), (network, "NS")] {
            let made = format!("D:P(A;OICI;FA;;;{me})(A;OICI;FA;;;SY)");
            let private = Private::of(&made).unwrap();
            // SAFETY: a descriptor the system made, which lives as long as `private`.
            let list = unsafe { sddl_in(private.attributes.lpSecurityDescriptor, DACL_SECURITY_INFORMATION) }.unwrap();
            assert!(list.contains(&format!(";;;{name})")), "{list}");
            for user in [local, network].into_iter().chain(others) {
                for list in [&list, &made] {
                    assert_eq!(lets_only(list, user), user == me, "{list} for {user}");
                }
            }
        }
    }
}
