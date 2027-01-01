// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// nvidia-smi, which tells how busy NVIDIA's GPUs are: gasho-daemon is linked statically and cannot open the driver's
// library. It runs on while someone looks, and tells anew every 2 s, as starting it each time takes longer than what it
// tells.
//
// One task has it, and only that task starts and ends it: another is not started before the one before has ended and
// was waited for. Each one who looks has a number (daemon/monitor.rs), and one of its own: nothing that was told for
// another is heard. Starting a process happens on the runtime's thread (runtime() in main.rs), and looking for it in the
// PATH on another: a folder there may not answer.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use gasho_protocol::MonitorGpu;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

use super::{Answer, Lane, gpu};

const ARGS: [&str; 3] = [
    "--query-gpu=index,pci.bus_id,name,utilization.gpu,memory.used,memory.total",
    "--format=csv,noheader,nounits",
    "--loop=2",
];
/// The lines of one answer come together: this long after the last one, they are all there.
const QUIET: Duration = Duration::from_millis(100);
/// How long what it tells next is waited for. It and the samples each keep their own 2 s, and it may be just about to.
const NEXT: Duration = Duration::from_millis(500);
/// How long after it ended by itself it is started again, while it is wanted.
const AGAIN: Duration = Duration::from_secs(30);
/// How long it is looked for.
const FOUND_WITHIN: Duration = Duration::from_secs(2);
/// The bytes of a line, and the lines and the bytes of an answer, at most. It tells some 100 bytes of each GPU: what
/// tells more than this is broken, or something else, and is ended before it fills the memory.
const MAX_LINE: usize = 4 * 1024;
const MAX_LINES: usize = 256;
const MAX_ANSWER: usize = 64 * 1024;

/// What is wanted of it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Nothing,
    /// That it runs, for the one who looks with this number.
    For(u64),
    /// That it never runs again: gasho-daemon ends.
    Never,
}

/// What it told.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// Nothing since the last time.
    Silent,
    /// The GPUs, in one answer.
    Rows(Vec<MonitorGpu>),
    /// It is not there, or it ended by itself.
    Failed,
}

/// For whom it runs, and what it told last. None: it does not run, and was waited for.
type Said = Option<(u64, Told)>;

/// The task that has nvidia-smi.
pub struct Smi {
    want: watch::Sender<Want>,
    said: watch::Receiver<Said>,
}

impl Smi {
    /// `find` is asked for the program each time it is started, on a thread of its own.
    pub fn new(mut find: impl FnMut() -> Option<PathBuf> + Send + 'static) -> Smi {
        let (want, wanted) = watch::channel(Want::Nothing);
        let (say, said) = watch::channel(None);
        let finder = Finder {
            find: Lane::new("nvidia-smi", move |()| find()),
            looking: None,
        };
        tokio::spawn(keep(finder, wanted, say));
        Smi { want, said }
    }

    /// Has one run for who looks with this number, and hears what it tells. The one of another number ends first.
    pub fn run_for(&self, number: u64) -> Listener {
        self.wants(Want::For(number));
        let mut said = self.said.clone();
        said.mark_unchanged();
        Listener { number, said }
    }

    /// Ends it.
    pub fn stop(&self) {
        self.wants(Want::Nothing);
    }

    /// Ends it for good: it is not started again, whatever is asked.
    pub fn close(&self) {
        self.wants(Want::Never);
    }

    fn wants(&self, next: Want) {
        self.want.send_if_modified(|want| {
            let changes = *want != Want::Never && *want != next;
            if changes {
                *want = next;
            }
            changes
        });
    }

    /// Waits until it no longer runs, once it is not wanted.
    pub async fn ended(&self) {
        let _ = self.said.clone().wait_for(Option::is_none).await;
    }
}

/// Hears what is told for one number.
pub struct Listener {
    number: u64,
    said: watch::Receiver<Said>,
}

impl Listener {
    /// What it told since the last time, waited for a little: Rows, Failed or Silent.
    pub async fn next(&mut self) -> Told {
        if *self.said.borrow() == Some((self.number, Told::Failed)) {
            return Told::Failed;
        }
        let heard = async {
            while self.said.changed().await.is_ok() {
                let said = self.said.borrow_and_update().clone();
                if let Some((number, told)) = said
                    && number == self.number
                    && told != Told::Silent
                {
                    return told;
                }
            }
            Told::Failed
        };
        tokio::time::timeout(NEXT, heard).await.unwrap_or(Told::Silent)
    }
}

/// nvidia-smi in the PATH, or where WSL puts it.
pub fn find() -> Option<PathBuf> {
    let wsl = Path::new("/usr/lib/wsl/lib/nvidia-smi");
    crate::self_update::which("nvidia-smi").or_else(|| crate::install::executable(wsl).then(|| wsl.to_path_buf()))
}

/// Whether it is wanted for `number`; not once nobody can say so any longer.
fn is_wanted(want: &watch::Receiver<Want>, number: u64) -> bool {
    want.has_changed().is_ok() && *want.borrow() == Want::For(number)
}

async fn unwanted(want: &mut watch::Receiver<Want>, number: u64) {
    let _ = want.wait_for(|w| *w != Want::For(number)).await;
}

/// Looks for it, once at a time.
struct Finder {
    find: Lane<(), Option<PathBuf>>,
    /// What is looked for and was not waited for to the end, as it was no longer wanted or took too long. Who wants it
    /// next waits for that one: the lane would refuse another.
    looking: Option<Answer<Option<PathBuf>>>,
}

impl Finder {
    async fn look(&mut self) -> Option<PathBuf> {
        let found = self.looking.get_or_insert_with(|| self.find.ask(())).await;
        self.looking = None;
        found.flatten()
    }
}

async fn keep(mut finder: Finder, mut want: watch::Receiver<Want>, say: watch::Sender<Said>) {
    loop {
        say.send_replace(None);
        let wanted = want.wait_for(|w| *w != Want::Nothing).await.map(|w| *w);
        let Ok(Want::For(number)) = wanted else { return };
        say.send_replace(Some((number, Told::Silent)));
        while is_wanted(&want, number) {
            let found = tokio::select! {
                biased;
                () = unwanted(&mut want, number) => break,
                found = tokio::time::timeout(FOUND_WITHIN, finder.look()) => found.ok().flatten(),
            };
            if let Some(program) = found {
                run(&program, number, &mut want, &say).await;
            }
            if !is_wanted(&want, number) {
                break;
            }
            say.send_replace(Some((number, Told::Failed)));
            tokio::select! {
                () = unwanted(&mut want, number) => {}
                () = tokio::time::sleep(AGAIN) => {}
            }
        }
    }
}

/// What has come of an answer.
#[derive(Default)]
struct Coming {
    /// The last line, which has not ended.
    line: Vec<u8>,
    rows: Vec<MonitorGpu>,
    lines: usize,
    bytes: usize,
}

impl Coming {
    /// Takes what came. False: it is more than nvidia-smi tells.
    fn take(&mut self, came: &[u8]) -> bool {
        self.bytes += came.len();
        for part in came.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if self.line.len() > MAX_LINE {
                return false;
            }
            if part.ends_with(b"\n") {
                self.lines += 1;
                self.rows.extend(gpu::row(&String::from_utf8_lossy(&self.line)));
                self.line.clear();
            }
        }
        self.bytes <= MAX_ANSWER && self.lines <= MAX_LINES
    }

    /// The GPUs of the answer, now that it is whole. The next one begins.
    fn whole(&mut self) -> Vec<MonitorGpu> {
        (self.lines, self.bytes) = (0, self.line.len());
        std::mem::take(&mut self.rows)
    }
}

/// Runs it until it is no longer wanted for `number`, ends by itself, or tells more than it may. It has ended, and was
/// waited for, when this returns.
async fn run(program: &Path, number: u64, want: &mut watch::Receiver<Want>, say: &watch::Sender<Said>) {
    let mut command = tokio::process::Command::new(program);
    command
        .args(ARGS)
        .env_clear()
        .envs(crate::managed::own_clean_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
    ends_with_this_thread(&mut command);
    // Nothing is waited for between this and its start.
    if !is_wanted(want, number) {
        return;
    }
    let Ok(mut child) = command.spawn() else { return };
    if let Some(mut out) = child.stdout.take() {
        let mut coming = Coming::default();
        let mut came = vec![0; 4096];
        loop {
            tokio::select! {
                // What it told as it is no longer wanted is dropped.
                biased;
                () = unwanted(want, number) => break,
                read = out.read(&mut came) => match read {
                    Ok(n) if n > 0 && coming.take(&came[..n]) => {}
                    _ => break,
                },
                () = tokio::time::sleep(QUIET), if coming.lines > 0 => {
                    let rows = coming.whole();
                    if !rows.is_empty() {
                        say.send_replace(Some((number, Told::Rows(rows))));
                    }
                }
            }
        }
    }
    // It may have ended already: it is waited for all the same.
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// The kernel ends it with the thread that starts it, which is the runtime's: also when gasho-daemon is killed, or ends
/// without having waited for it.
#[cfg(target_os = "linux")]
fn ends_with_this_thread(command: &mut tokio::process::Command) {
    let parent = std::process::id();
    // SAFETY: only prctl, getppid and _exit, which are async-signal-safe, run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong);
            // gasho-daemon ended before the kernel was told.
            if libc::getppid() as u32 != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
}

// The stand-ins of nvidia-smi are scripts of sh.
#[cfg(all(test, unix))]
pub(crate) mod tests;
