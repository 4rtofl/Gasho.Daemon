// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    GetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

use super::security::Private;
use super::{done, wide};

pub use super::security::{is_own, is_private};

/// Makes `dir`, and the folders above it that are not there, for this user alone: so is what is made in them. One that
/// is there stays as it is.
pub fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    match create_private_dir(dir) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        // Made meanwhile.
        Err(_) if dir.is_dir() => return Ok(()),
        Err(e) => return Err(e),
    }
    create_private_dir_all(dir.parent().ok_or(io::ErrorKind::NotFound)?)?;
    create_private_dir(dir).or_else(|e| if dir.is_dir() { Ok(()) } else { Err(e) })
}

/// Makes `dir` for this user alone; fails when it is there already.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let private = Private::folder()?;
    // SAFETY: the path ends with a 0, and the attributes live through the call.
    done(unsafe { CreateDirectoryW(wide(dir).as_ptr(), private.attributes()) })
}

/// For a file that the opening makes.
pub trait OpenPrivate {
    /// For this user alone: here, a file is as private as the folder it is made in (create_private_dir_all), and the
    /// home folder is its user's alone. What must be private wherever it is, is made so after (make_private).
    fn private(&mut self) -> &mut Self;
}

impl OpenPrivate for OpenOptions {
    fn private(&mut self) -> &mut Self {
        self
    }
}

#[cfg(feature = "tokio")]
impl OpenPrivate for tokio::fs::OpenOptions {
    fn private(&mut self) -> &mut Self {
        self
    }
}

/// How a file is opened that anybody may have put there.
pub trait OpenCarefully {
    /// Does not wait for the other end of a named pipe: none is in a folder here.
    fn without_waiting(&mut self) -> &mut Self;
    /// Neither waits nor follows a link at its end: opens the link itself, which is no file.
    fn without_following(&mut self) -> &mut Self;
}

impl OpenCarefully for OpenOptions {
    fn without_waiting(&mut self) -> &mut Self {
        self
    }
    fn without_following(&mut self) -> &mut Self {
        self.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
    }
}

#[cfg(feature = "tokio")]
impl OpenCarefully for tokio::fs::OpenOptions {
    fn without_waiting(&mut self) -> &mut Self {
        self
    }
    fn without_following(&mut self) -> &mut Self {
        self.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
    }
}

/// Lets only this user open the file `path`.
pub fn make_private(path: &Path) -> io::Result<()> {
    Private::file()?.put_on(path)
}

/// Lets only this user enter the folder `dir`, and open what is in it.
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    // Put on a folder, it is put on everything in it too: not each time.
    if is_private(dir)? {
        return Ok(());
    }
    Private::folder()?.put_on(dir)
}

/// Lets everybody run the file `path`: a file runs by its name here.
pub fn make_program(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(|_| ())
}

/// What a program's file name ends with.
const PROGRAMS: [&str; 4] = ["exe", "com", "cmd", "bat"];

/// Whether `path` is a file that runs, by its name.
pub fn is_program(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| PROGRAMS.iter().any(|p| p.eq_ignore_ascii_case(e)))
        && path.is_file()
}

/// The name of the program `name` as a file.
pub fn program_file(name: &str) -> String {
    format!("{name}.exe")
}

/// Whether this user may run (or enter) `path`.
pub fn can_run(path: &Path) -> bool {
    path.is_dir() || is_program(path)
}

/// Whether this user may write to `path`.
pub fn can_write(path: &Path) -> bool {
    let mut o = OpenOptions::new();
    o.write(true);
    if path.is_dir() {
        // The right to add a file to it.
        o.access_mode(0x2).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    o.open(path).is_ok()
}

/// Makes `link`, which leads to the folder `target`: a junction, which needs no right of an administrator's. Where it
/// leads is written in it as a whole path.
pub fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    let target = whole(target, link)?;
    std::fs::create_dir(link)?;
    point(link, &target).inspect_err(|_| {
        let _ = std::fs::remove_dir(link);
    })
}

/// Makes `link`, which leads to the file `target`: a symbolic link where this user may make one (Developer Mode), else
/// another name of the same file, which a program that replaces the file by another does not follow.
pub fn link_file(target: &Path, link: &Path) -> io::Result<()> {
    let to = whole(target, link)?;
    std::os::windows::fs::symlink_file(&to, link).or_else(|_| std::fs::hard_link(&to, link))
}

/// Makes `link` lead to the folder `target`, in place of where it leads now: at no time is there none. `aside` is a
/// name beside it that nothing has.
pub fn replace_link_dir(target: &Path, link: &Path, _aside: &Path) -> io::Result<()> {
    if !link.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        return link_dir(target, link);
    }
    // A junction cannot take the place of another by a rename; where it leads is written over, in one step.
    let target = whole(target, link)?;
    point(link, &target)
}

/// Removes a link, and nothing of where it leads.
pub fn remove_link(link: &Path) -> io::Result<()> {
    // A link to a folder is a folder.
    std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link))
}

/// `target` as a whole path; one that is not starts at the folder of `link`, as a symbolic link's does.
fn whole(target: &Path, link: &Path) -> io::Result<PathBuf> {
    if target.is_absolute() {
        return std::path::absolute(target);
    }
    std::path::absolute(link.parent().unwrap_or(Path::new(".")).join(target))
}

/// Writes into the folder `link` that it leads to `target`.
fn point(link: &Path, target: &Path) -> io::Result<()> {
    let to = plain(target);
    // The name the system follows, then the one it shows; each ends with a 0 that its length leaves out.
    let follows = wide(format!(r"\??\{}", to.display()));
    let shows = wide(&to);
    let bytes = |w: &[u16]| w.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
    let too_long = || io::Error::new(io::ErrorKind::InvalidInput, "the path is too long");
    let number = |n: usize| u16::try_from(n).map(u16::to_le_bytes).map_err(|_| too_long());
    let (follows_len, shows_len) = ((follows.len() - 1) * 2, (shows.len() - 1) * 2);
    let mut names = Vec::new();
    names.extend(number(0)?);
    names.extend(number(follows_len)?);
    names.extend(number(follows_len + 2)?);
    names.extend(number(shows_len)?);
    names.extend(bytes(&follows));
    names.extend(bytes(&shows));
    // REPARSE_DATA_BUFFER: the tag, how long what follows is, two bytes of nothing, and that.
    let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    data.extend(number(names.len())?);
    data.extend([0, 0]);
    data.extend(names);
    let dir = OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)?;
    let mut returned = 0;
    // SAFETY: the buffer is as long as said, and the call waits.
    done(unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    })
}

/// Where a path leads, without its links: as people write it ("C:\…"), not as canonicalize does ("\\?\C:\…"), which
/// many programs do not take.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(|p| plain(&p))
}

/// `path` without the "\\?\" before it, where it means the same without.
pub fn plain(path: &Path) -> PathBuf {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return path.to_path_buf();
    };
    let start = match prefix.kind() {
        Prefix::VerbatimDisk(d) => format!("{}:", char::from(d)),
        Prefix::VerbatimUNC(server, share) => {
            format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy())
        }
        _ => return path.to_path_buf(),
    };
    let mut out = std::ffi::OsString::from(start);
    out.push(parts.as_path());
    PathBuf::from(out)
}

/// What tells a file from every other one, whatever its path.
pub fn id_of(file: &File) -> io::Result<(u64, u64)> {
    // SAFETY: a struct of numbers, which the call fills.
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: an open file.
    done(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut i) })?;
    let index = u64::from(i.nFileIndexHigh) << 32 | u64::from(i.nFileIndexLow);
    Ok((i.dwVolumeSerialNumber.into(), index))
}

/// As `id_of`, of what is at `path` (a link itself, not where it leads).
pub fn id_at(path: &Path) -> io::Result<(u64, u64)> {
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    id_of(&file)
}

/// The permissions of a file, as chmod takes them: Windows has none of them, and a file is its user's to read and
/// write.
pub fn mode_of(m: &Metadata) -> u32 {
    if m.permissions().readonly() { 0o400 } else { 0o600 }
}
