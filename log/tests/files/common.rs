// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use gasho_log::{Clock, Line, Options, Sweep};
use tempfile::TempDir;

/// 2027-01-02T03:04:05.678Z
pub const NOW: i64 = 1_798_859_045_678;
pub const DAY: i64 = 86_400_000;

/// A clock that stands still until it is moved.
pub struct At(AtomicI64);

impl At {
    pub fn new(ms: i64) -> Arc<At> {
        Arc::new(At(AtomicI64::new(ms)))
    }
    pub fn add(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for At {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A log of `dir` by `clock`, swept only when the test says so.
pub fn options(dir: &Path, clock: &Arc<At>) -> Options {
    Options {
        clock: clock.clone(),
        sweep: Sweep::Off,
        ..Options::new(dir)
    }
}

/// A program that is being started has all that this process has open, and so the locks of the other tests' logs, until it
/// runs. So none is started while a test has a `Dir`.
static STARTS: RwLock<()> = RwLock::new(());

/// A folder for a test that starts no program.
pub struct Dir {
    dir: TempDir,
    _quiet: RwLockReadGuard<'static, ()>,
}

impl Dir {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

pub fn tempdir() -> Dir {
    let quiet = quiet();
    Dir {
        dir: tempfile::tempdir().unwrap(),
        _quiet: quiet,
    }
}

/// Until it is dropped, no program is started: for one that did, and now has a log itself.
pub fn quiet() -> RwLockReadGuard<'static, ()> {
    STARTS.read().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a program.
pub fn start(c: &mut Command) -> Child {
    let _alone = STARTS.write().unwrap_or_else(PoisonError::into_inner);
    c.spawn().unwrap()
}

/// Starts a program and waits for what it says.
pub fn output(c: &mut Command) -> Output {
    start(c.stdout(Stdio::piped()).stderr(Stdio::piped()))
        .wait_with_output()
        .unwrap()
}

/// The files of the folder, sorted, without the gates.
pub fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| !n.starts_with('.'))
        .collect();
    all.sort();
    all
}

/// What a file holds, unpacked when it is compressed.
pub fn text(dir: &Path, name: &str) -> String {
    let raw = std::fs::read(dir.join(name)).unwrap();
    if !name.ends_with(".gz") {
        return String::from_utf8(raw).unwrap();
    }
    let mut out = String::new();
    GzDecoder::new(&raw[..]).read_to_string(&mut out).unwrap();
    out
}

/// The lines of a file, each of which must be whole. An empty one is before the line of a panic.
pub fn lines(dir: &Path, name: &str) -> Vec<Line> {
    text(dir, name)
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| Line::parse(l).unwrap_or_else(|| panic!("{name}: {l}")))
        .collect()
}

pub fn texts(dir: &Path, name: &str) -> Vec<String> {
    lines(dir, name).into_iter().map(|l| l.text).collect()
}

pub fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

/// Puts a compressed file with `text` there.
pub fn put_gz(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), pack(text.as_bytes())).unwrap();
}

/// Has the file last written at `ms`, as the clock of a test does not.
pub fn written_at(dir: &Path, name: &str, ms: i64) {
    let file = std::fs::File::options().write(true).open(dir.join(name)).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(ms as u64))
        .unwrap();
}

/// Waits until `f` gives something: a minute at most.
pub fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// How each of `running` ended; none is left running.
pub fn ended(mut running: Vec<Child>) -> Vec<ExitStatus> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let all: Option<Vec<_>> = running.iter_mut().map(|c| c.try_wait().unwrap()).collect();
        if let Some(all) = all {
            return all;
        }
        if Instant::now() > end {
            for c in &mut running {
                let _ = c.kill();
                let _ = c.wait();
            }
            panic!("a process did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

const CHILD: &str = "GASHO_LOG_TEST_DIR";

/// The folder, in the process that `again` starts.
pub fn child() -> Option<PathBuf> {
    std::env::var_os(CHILD).map(PathBuf::from)
}

/// Runs this program's test `name` again, in a process of its own in which `child` gives `dir`.
pub fn again(name: &str, dir: &Path) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", name]).env(CHILD, dir);
    c
}
