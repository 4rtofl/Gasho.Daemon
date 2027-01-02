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
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    READ_CONTROL,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

use super::security::Private;
use super::{done, owned, wide};

pub use super::security::{is_own, is_own_alone, is_private};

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
    let (path, private) = (however_long(dir)?, Private::folder()?);
    // SAFETY: the path ends with a 0, and the attributes live through the call.
    done(unsafe { CreateDirectoryW(path.as_ptr(), private.attributes()) })
}

/// Makes the file `path` for this user alone, whatever the folder it is in gives to what is made there, and opens it to
/// read it and to write at its end. Fails when one is there already.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    let (path, private) = (however_long(path)?, Private::file()?);
    // SAFETY: the path ends with a 0, and the attributes live through the call.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_READ | (FILE_GENERIC_WRITE & !FILE_WRITE_DATA),
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            private.attributes(),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    owned(handle).map(File::from)
}

/// Opens the folder `dir`, or the link to one itself. Until what this gives is closed, nobody removes or renames it, and so
/// none puts another in its place.
pub fn hold_dir(dir: &Path) -> io::Result<File> {
    hold(dir, 0)
}

fn hold(dir: &Path, rights: u32) -> io::Result<File> {
    OpenOptions::new()
        // Who may only look at the folder, and not at what is in it, keeps nobody from removing it.
        .access_mode(rights | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)
}

/// As `hold_dir`, if it is no link, this user's own, and lets in nobody else.
pub fn hold_private_dir(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::MetadataExt;
    let refused = |why: &str| {
        let text = format!("the folder {} {why}", dir.display());
        Err(io::Error::new(io::ErrorKind::PermissionDenied, text))
    };
    let held = hold(dir, READ_CONTROL)?;
    if held.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return refused("is a link");
    }
    if !is_own_alone(&held)? {
        return refused("is another user's, or others may open it");
    }
    Ok(held)
}

/// `path` as the system takes one of any length: from some 250 characters on only a whole one, with "\\?\" before it.
fn however_long(path: &Path) -> io::Result<Vec<u16>> {
    let whole = std::path::absolute(path)?;
    let short = wide(&whole);
    let mut parts = whole.components();
    let Some(Component::Prefix(prefix)) = parts.next().filter(|_| short.len() >= 240) else {
        return Ok(short);
    };
    let mut long = std::ffi::OsString::from(r"\\?\");
    match prefix.kind() {
        Prefix::Disk(_) => long.push(&whole),
        Prefix::UNC(server, share) => {
            long.push(r"UNC\");
            long.push(server);
            long.push(r"\");
            long.push(share);
            long.push(parts.as_path());
        }
        _ => return Ok(short),
    }
    Ok(wide(long))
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

/// As `make_private_dir`, for a folder that may hold what is not gasho-daemon's: who may open what is in it already stays.
pub fn make_private_dir_alone(dir: &Path) -> io::Result<()> {
    Private::folder()?.put_on_alone(dir)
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
pub fn real_path(path: impl AsRef<Path>) -> io::Result<PathBuf> {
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
    id_of(&pin(path)?)
}

/// Opens what is at `path` (a link itself) to know it again by `id_of`: until this is closed, no other gets its number, even
/// once it is gone. It keeps nobody from anything.
pub fn pin(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// The permissions of a file, as chmod takes them: Windows has none of them, and a file is its user's to read and
/// write.
pub fn mode_of(m: &Metadata) -> u32 {
    if m.permissions().readonly() { 0o400 } else { 0o600 }
}

/// Makes `link`, which leads to what is at `target`, a file or a folder; one relative starts at the folder of `link`.
pub fn link(target: &Path, link: &Path) -> io::Result<()> {
    if whole(target, link)?.is_dir() {
        link_dir(target, link)
    } else {
        link_file(target, link)
    }
}

/// Makes `dir`; fails when it is there already. Who may enter it is who may enter the folder it is in.
pub fn create_dir_as(dir: &Path, _: &Metadata) -> io::Result<()> {
    std::fs::create_dir(dir)
}

/// A file unpacked from an archive: whether it runs is said by its name here.
pub fn make_program_if(path: &Path, _run: bool) -> io::Result<()> {
    make_program(path)
}

/// What tells a file from one made at its path later: its number, which may be used again, and when it was made.
pub fn mark_of(path: &Path) -> Option<String> {
    use std::os::windows::fs::MetadataExt;
    let made = std::fs::symlink_metadata(path).ok()?.creation_time();
    Some(format!("{}-{made}", id_at(path).ok()?.1))
}

/// Opens a file to read, and to change its times.
pub fn open_to_date(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES)
        .open(path)
}

/// Gives a file that was just written its time, and waits until it is on the disk (Windows asks for the right to write
/// for that; of a file that is for reading only, it is left to Windows).
pub fn settle(path: &Path, modified: Option<std::time::SystemTime>) -> io::Result<()> {
    if let Some(at) = modified {
        let _ = open_to_date(path)?.set_modified(at);
    }
    match OpenOptions::new().write(true).open(path) {
        Ok(f) => f.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(e),
    }
}

/// A folder for what needs a short path (a socket).
pub fn short_temp() -> PathBuf {
    std::env::temp_dir()
}

/// As `real_path`, without holding up what else the thread does.
#[cfg(feature = "tokio")]
pub async fn real_path_async(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    tokio::fs::canonicalize(path).await.map(|p| plain(&p))
}

/// A path as a program of Unix writes it (git: "C:/…"), as paths are written here.
pub fn native(path: &str) -> String {
    path.replace('/', r"\")
}

/// A path that a file of git's has.
pub fn path_of_bytes(bytes: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(bytes).ok().map(|t| native(t).into())
}

/// The folder above all of the system's disk.
pub fn root() -> &'static str {
    static ROOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| format!(r"{}\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())))
}

/// Whether no file here can have the name `name`, or it is a path. A device's name (NUL, COM1) is the device also with
/// an ending.
pub fn bad_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let numbered = |of: &str| {
        stem.strip_prefix(of)
            .is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| matches!(c, '0'..='9' | '¹' | '²' | '³')))
    };
    name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        || name.ends_with(['.', ' '])
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || numbered("COM")
        || numbered("LPT")
}

/// Another text once the file `m` is of is written anew (its size, when it was written) or replaced (when it was made).
pub fn stamp_of(m: &Metadata) -> String {
    use std::os::windows::fs::MetadataExt;
    format!("{:x}-{:x}-{:x}", m.file_size(), m.last_write_time(), m.creation_time())
}

/// The regular file `path` of `dir`, no part of it a link: where the file that was opened is, is asked of Windows once
/// it is open, so that what somebody puts there meanwhile cannot lead outside.
pub fn open_inside(dir: &Path, path: &Path) -> io::Result<File> {
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(n) if !bad_name(&n.to_string_lossy())))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let whole = std::fs::canonicalize(dir)?.join(path);
    let file = OpenOptions::new().read(true).without_following().open(&whole)?;
    let is = place_of(&file)?;
    let same = is.to_string_lossy().to_lowercase() == whole.to_string_lossy().to_lowercase();
    if !same || !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// Where an open file is, as canonicalize writes it.
fn place_of(file: &File) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut text = vec![0u16; 32_768];
    // SAFETY: an open file, and a buffer as long as said.
    let n =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), text.as_mut_ptr(), text.len() as u32, 0) } as usize;
    if n == 0 || n >= text.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&text[..n]).into())
}

/// The path of a folder that is never there, for a setting that takes one: a file's, as anybody can make a folder in
/// the one above all ("/dev/null" there).
pub fn no_folder() -> String {
    std::env::current_exe().map_or_else(|_| "NUL".into(), |p| p.to_string_lossy().into_owned())
}
