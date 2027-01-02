// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Stopping Claude (session.interrupt) and the work it runs in the background (session.stopTask) in a session started
// from Gasho, by the keys of Claude Code's terminal (the parts of daemon.ts that 4rtofl/Gasho.Daemon#15 moves): Esc for
// Claude's turn, and Claude Code's list of background tasks (/tasks) for the rest. A key is pressed only when the
// screen shows what it is for: an Esc on the prompt box stops Claude (two in a row open its rewind dialog), and an
// Enter there can send Claude Code's suggestion for the next message.
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{BackgroundTask, BackgroundTaskKind, CommandResult, SessionStatus};
use tokio::time::Instant;

use super::Daemon;
use super::busy::{failed, warned};
use crate::antigravity::NOT_WORKING;
use crate::dialogs::{
    TaskRow, TasksDialog, agent_row_focused, task_row_active, task_row_kind, task_row_shows, tasks_dialog,
    tasks_item_focused, waiting_for_background, waits_for_reset,
};
use crate::launch::{TypeResult, result};
use crate::log;
use crate::screen::{Screen, typed_in_box};
use crate::util::{aside, by_name};

/// How long input waits after an interrupt, so Claude Code has put the stopped prompt back first.
pub(crate) const INTERRUPT_SETTLE: Duration = Duration::from_millis(1500);
/// A stop asked for again this soon after one is not sent: a second Esc right after the first opens Claude Code's
/// rewind dialog, which takes the keys. One that failed is not counted (see forget_stop).
const INTERRUPT_REPEAT: Duration = Duration::from_secs(3);
/// How many tasks one stop goes through at most, and how many keys move the cursor to one.
const MAX_TASK_STOPS: usize = 20;
const MAX_TASK_MOVES: usize = 30;
/// How long a session whose work is handed on has to stop, and how often it is looked at.
const HANDED_ON_WAIT: Duration = Duration::from_secs(5);
const HANDED_ON_STEP: Duration = Duration::from_millis(200);
const ONLY_BACKGROUND: &str =
    "Claude の作業は終わっています。バックグラウンドで動いているものは、その一覧の「止める」で止めてください。";
const UNSURE_STOPPED: &str = "前のセッションが止まっているかを、確かめられませんでした。同じフォルダーで作業を続けていないか、前のセッションを見てください。";
const STOP_BUSY_TYPING: &str =
    "いま端末に入力しているため、止められませんでした。少し待ってから、もう一度押してください。";

/// What waitTasks waits for.
enum Tasks {
    /// The list as `done` wanted it, or None when it was to be closed.
    Shown(Option<TasksDialog>),
    TimedOut,
}

impl Daemon {
    /// Stops Claude (session.interrupt): its turn with Esc, as in the terminal. Once the turn has ended, Claude Code
    /// still reports the session as busy while subagents or workflows that Claude started run on in the background
    /// (Claude goes on when they report); Esc would stop nothing then, so those are stopped instead (see stop_tasks).
    /// Shells and monitors are not: the session is idle while only they run, and they are stopped from the list of its
    /// background work. One stop at a time (see INTERRUPT_REPEAT).
    pub(crate) async fn interrupt(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let Some((terminal, pid, name, hibernated)) = self.managed().get(session_id).map(|m| {
            (
                m.terminal.clone(),
                m.pid.0,
                by_name(&m.name, session_id),
                m.hibernated.is_some(),
            )
        }) else {
            return failed("このセッションは Gasho から止められません。公式アプリで止めてください。");
        };
        if hibernated {
            return failed(NOT_WORKING);
        }
        let recently = self
            .busy
            .last_stop
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|at| at.elapsed() < INTERRUPT_REPEAT);
        if recently {
            return result(true);
        }
        let status = self.current_status(pid).await;
        if status != Some(SessionStatus::Busy) {
            let why = status
                .and_then(|s| serde_json::to_value(s).ok())
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "out of Claude Code's list".into());
            log!("{name}: not stopped, for being {why}");
            let running = self
                .state
                .lock()
                .unwrap()
                .tracked
                .get(session_id)
                .is_some_and(|i| i.background.as_ref().is_some_and(|b| !b.is_empty()));
            return failed(if running { ONLY_BACKGROUND } else { NOT_WORKING });
        }
        let at = Instant::now();
        self.busy.last_stop.lock().unwrap().insert(session_id.into(), at);
        let screen = self.l().terminals.screen(&terminal).await.ok();
        if screen.is_some_and(|s| waiting_for_background(&s.plain)) {
            log!("{name}: Claude waits for work in the background; stopping its subagents and workflows");
            let r = self
                .stop_tasks(
                    session_id,
                    None,
                    Some(&|k| matches!(k, BackgroundTaskKind::Agent | BackgroundTaskKind::Workflow)),
                )
                .await;
            // Whatever failed, no Esc went to the prompt box: one only closes the list of background tasks.
            if !r.ok || r.warning.is_some() {
                self.forget_stop(session_id, at);
            }
            return r;
        }
        // An input whose Enter came back "unsure" has been taken if the session is busy: it must not be sent again when
        // Claude Code puts the stopped text back into the box.
        if let Some(head) = self.managed().peek_mut(session_id)
            && head.entered
            && !head.entered_while_busy
        {
            head.seen_busy = true;
        }
        if let Err(e) = self.l().terminals.keys(&terminal, &["Esc"]).await {
            log!("{name}: could not press Esc {e}", e = aside(&e));
            self.forget_stop(session_id, at);
            return failed("端末を操作できなかったため、止められませんでした。");
        }
        self.busy
            .last_stop
            .lock()
            .unwrap()
            .insert(session_id.into(), Instant::now());
        self.l()
            .settle_until
            .lock()
            .unwrap()
            .insert(session_id.into(), Instant::now() + INTERRUPT_SETTLE);
        self.schedule_refresh(Duration::from_millis(500));
        result(true)
    }

    /// Stops the session `id`, whose work another one is to go on with in the same folder: its turn, or Claude Code's
    /// wait to go on by itself once its usage limit is reset. One that does nothing is left as it is. What may have it go
    /// on later all the same, for the person; or why it may still work.
    pub(crate) async fn stop_handed_on(self: &Arc<Self>, id: &str) -> Result<Option<String>, String> {
        let r = if self.codex.has(id) {
            self.codex.interrupt(id).await
        } else if let Some(acp) = self.acp_of(id) {
            acp.interrupt(id).await
        } else {
            self.interrupt(id).await
        };
        let background = r.error.as_deref() == Some(ONLY_BACKGROUND);
        let idle = [NOT_WORKING, ONLY_BACKGROUND];
        if let Some(why) = r.error.filter(|e| !idle.contains(&e.as_str())).or(r.warning) {
            return Err(why);
        }
        // An interrupt is only asked for: the turn ends later, and an input that waits starts another.
        let until = Instant::now() + HANDED_ON_WAIT;
        let status = loop {
            let info = self.info_of(id);
            let claude = self
                .managed()
                .get(id)
                .filter(|m| m.hibernated.is_none())
                .map(|m| m.pid.0);
            let status = match claude {
                Some(pid) => self.current_status(pid).await,
                None => info.as_ref().map(|i| i.status),
            };
            let waits = info.is_some_and(|i| i.pending_inputs.is_some_and(|n| n.0 > 0));
            if status != Some(SessionStatus::Busy) && !waits {
                break status;
            }
            if Instant::now() >= until {
                return Err("止めようとしましたが、まだ作業中か、待っている入力があります。".into());
            }
            tokio::time::sleep(HANDED_ON_STEP).await;
        };
        let asleep = self.managed().get(id).is_none_or(|m| m.hibernated.is_some());
        if !asleep && !self.stop_waiting_for_reset(id).await? {
            return Ok(Some(UNSURE_STOPPED.into()));
        }
        let awaits = self.awaiting_of(id).map(|a| a.for_);
        Ok(match (status, awaits) {
            (_, Some(what)) => Some(format!(
                "前のセッションは「{what}」を待っていて、終わると自分で作業を続けます。続けさせないときは、前のセッションを削除してください。"
            )),
            (Some(SessionStatus::Waiting), _) => Some(
                "前のセッションは、確認を待ったまま残っています。答えると作業を続けるので、答えないでください。".into(),
            ),
            _ if background => Some(
                "前のセッションがバックグラウンドで動かしているものは、止めていません。終わると、前のセッションが作業を続けることがあります。".into(),
            ),
            (Some(SessionStatus::Idle), _) => None,
            _ if asleep => None,
            _ => Some(UNSURE_STOPPED.into()),
        })
    }

    /// Has the Claude Code of the session `id` no longer wait for its usage limit to be reset, if it does. False: its
    /// screen could not be read.
    async fn stop_waiting_for_reset(&self, id: &str) -> Result<bool, String> {
        const LEFT: &str = "利用枠がリセットされると、自分で作業を続けます。";
        let Some(terminal) = self.managed().get(id).map(|m| m.terminal.clone()) else {
            return Ok(true);
        };
        let waits = async || {
            let screen = self.l().terminals.screen(&terminal).await;
            screen.map(|s| waits_for_reset(&s.plain))
        };
        match waits().await {
            Ok(true) => {}
            Ok(false) => return Ok(true),
            Err(e) => {
                log!(
                    "{id}: could not read whether it goes on once its usage limit is reset {e}",
                    e = aside(&e)
                );
                return Ok(false);
            }
        }
        if let Err(e) = self.l().terminals.keys(&terminal, &["Esc"]).await {
            log!(
                "{id} goes on once its usage limit is reset: could not press Esc {e}",
                e = aside(&e)
            );
            return Err(LEFT.into());
        }
        let until = Instant::now() + HANDED_ON_WAIT;
        while Instant::now() < until {
            if waits().await == Ok(false) {
                return Ok(true);
            }
            tokio::time::sleep(HANDED_ON_STEP).await;
        }
        Err(LEFT.into())
    }

    /// The stop recorded `at` failed: it may be asked for again at once. (Unless another was recorded meanwhile.)
    fn forget_stop(&self, session_id: &str, at: Instant) {
        let mut last = self.busy.last_stop.lock().unwrap();
        if last.get(session_id) == Some(&at) {
            last.remove(session_id);
        }
    }

    /// Stops work running in the background (session.stopTask): the task `task_id` of the session's `background`, or
    /// else all the work that `which` takes (all of it without). Done as by hand in Claude Code's list of background
    /// tasks (see open_tasks): the cursor is moved to the task's row, x stops it, and Esc closes the list. Claude Code
    /// then tells Claude that the person stopped it. A key is pressed only when the screen shows what it is for; nothing
    /// else is typed into the session meanwhile.
    pub(crate) async fn stop_tasks(
        self: &Arc<Self>,
        session_id: &str,
        task_id: Option<&str>,
        which: Option<&(dyn Fn(BackgroundTaskKind) -> bool + Sync)>,
    ) -> CommandResult {
        let Some((terminal, pid, name, hibernated)) = self.managed().get(session_id).map(|m| {
            (
                m.terminal.clone(),
                m.pid.0,
                by_name(&m.name, session_id),
                m.hibernated.is_some(),
            )
        }) else {
            return failed("このセッションは Gasho から起動したものではないため、止められません。");
        };
        if hibernated {
            return failed("このタスクは、もう終わっています。");
        }
        let known: Vec<BackgroundTask> = self
            .state
            .lock()
            .unwrap()
            .tracked
            .get(session_id)
            .and_then(|i| i.background.clone())
            .unwrap_or_default();
        let target = task_id.and_then(|id| known.iter().find(|x| x.id == id)).cloned();
        if task_id.is_some() && target.is_none() {
            return failed("このタスクは、もう終わっています。");
        }
        if !self.l().flushing.lock().unwrap().insert(terminal.clone()) {
            return failed(STOP_BUSY_TYPING);
        }
        let r = self
            .stop_tasks_in(&terminal, pid, &name, target.as_ref(), &known, which)
            .await;
        self.l().flushing.lock().unwrap().remove(&terminal);
        self.schedule_refresh(Duration::from_millis(500));
        r
    }

    async fn stop_tasks_in(
        self: &Arc<Self>,
        terminal: &str,
        pid: i64,
        name: &str,
        target: Option<&BackgroundTask>,
        known: &[BackgroundTask],
        which: Option<&(dyn Fn(BackgroundTaskKind) -> bool + Sync)>,
    ) -> CommandResult {
        let t = &self.l().terminals;
        match self.open_tasks(terminal, pid).await {
            Ok(Ok(_)) => {}
            Ok(Err(why)) => return failed(&why),
            Err(e) => {
                log!("{name}: could not stop background work {e}", e = aside(&e));
                return failed("端末を操作できなかったため、止められませんでした。");
            }
        }
        let mut stopped = 0;
        let mut error: Option<String> = None;
        let keyed: Result<(), String> = async {
            for _ in 0..MAX_TASK_STOPS {
                if error.is_some() {
                    break;
                }
                // The view of one task closes once it is stopped.
                let Some(d) = self.read_tasks(terminal).await else {
                    break;
                };
                let rows = match d {
                    TasksDialog::Details => {
                        t.keys(terminal, &["Left"]).await?;
                        if matches!(
                            self.wait_tasks(
                                terminal,
                                |x| matches!(x, Some(TasksDialog::List { .. })),
                                Duration::from_secs(2)
                            )
                            .await,
                            Tasks::TimedOut
                        ) {
                            error = Some("Claude Code のタスクの一覧を開けませんでした。".into());
                        }
                        continue;
                    }
                    TasksDialog::List { rows, .. } => rows,
                };
                let active: Vec<TaskRow> = rows.into_iter().filter(task_row_active).collect();
                let wanted = |r: &TaskRow| match which {
                    None => true,
                    Some(w) => kind_of_row(r, known).is_some_and(w),
                };
                let row = match target {
                    Some(task) => match row_of_task(&active, task, known) {
                        Ok(r) => r,
                        Err(why) => {
                            error = Some(why);
                            None
                        }
                    },
                    None => active.iter().find(|r| wanted(r)).cloned(),
                };
                let Some(row) = row else { break };
                if !self.select_task_row(terminal, &row, stopped > 0).await? {
                    error = Some("Claude Code のタスクの一覧で、止めるタスクを選べませんでした。".into());
                    break;
                }
                t.keys(terminal, &["x"]).await?;
                let count = active.len();
                let left = move |x: Option<&TasksDialog>| match x {
                    Some(TasksDialog::List { rows, .. }) => rows.iter().filter(|r| task_row_active(r)).count() < count,
                    _ => true,
                };
                if matches!(
                    self.wait_tasks(terminal, left, Duration::from_secs(2)).await,
                    Tasks::TimedOut
                ) {
                    error = Some("タスクが止まったかどうか、確かめられませんでした。".into());
                    break;
                }
                stopped += 1;
                if target.is_some() {
                    break;
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = keyed {
            log!("{name}: could not stop background work {e}", e = aside(&e));
            // Left open, the list hides that Claude waits: a stop asked for again would only close it.
            self.close_tasks(terminal).await;
            return failed("端末を操作できなかったため、止められませんでした。");
        }
        self.close_tasks(terminal).await;
        log!(
            "{name}: stopped {stopped} background task(s){}",
            error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
        );
        match (error, stopped) {
            (Some(e), 0) => failed(&e),
            (Some(e), n) => warned(format!("{n} 件は止めましたが、{e}")),
            (None, 0) => warned("止めるものは動いていませんでした。".into()),
            (None, _) => result(true),
        }
    }

    /// Opens Claude Code's list of background tasks in a session's terminal, from its prompt box: with /tasks once
    /// Claude's turn has ended; while it runs (/tasks would only wait in Claude Code's queue), with ↓, which gives the
    /// keys to the item for the background tasks under the prompt box, and Enter. Enter only once that item shows it has
    /// the keys: on the prompt box, Enter could send Claude Code's suggestion for the next message. Returns the list (or
    /// the view of its only task), or why it was not opened; Err when the terminal could not be used.
    async fn open_tasks(&self, terminal: &str, pid: i64) -> Result<Result<TasksDialog, String>, String> {
        let t = &self.l().terminals;
        let status = self.current_status(pid).await;
        if status == Some(SessionStatus::Waiting) {
            return Ok(Err(
                "Claude Code が確認を待っているため、止められませんでした。確認に答えてから、もう一度押してください。"
                    .into(),
            ));
        }
        let screen = t.screen(terminal).await?;
        if let Some(open) = tasks_dialog(&screen.plain) {
            return Ok(Ok(open));
        }
        match typed_in_box(&screen) {
            None => return Ok(Err("端末にほかの画面が開いているため、止められませんでした。".into())),
            Some(typed) if !typed.is_empty() => {
                return Ok(Err(
                    "端末の入力欄に書きかけの文があるため、止められませんでした。".into()
                ));
            }
            Some(_) => {}
        }
        if status == Some(SessionStatus::Busy) && !waiting_for_background(&screen.plain) {
            t.keys(terminal, &["Down"]).await?;
            let focused = self
                .wait_screen(
                    terminal,
                    |s: &Screen| tasks_item_focused(s) || agent_row_focused(&s.plain),
                    Duration::from_millis(1500),
                    Duration::from_millis(150),
                )
                .await;
            if !focused.as_ref().is_some_and(tasks_item_focused) {
                // ↓ went to the row of subagents under the footer (when only they run): ↑ gives the keys back to the box.
                if focused.is_some() {
                    t.keys(terminal, &["Up"]).await?;
                }
                return Ok(Err(
                    "Claude の作業中は、これを止められませんでした。作業が終わってから、もう一度押してください。"
                        .into(),
                ));
            }
            t.keys(terminal, &["Enter"]).await?;
        } else if self.type_input(terminal, "/tasks", false, true, None).await? == TypeResult::NotTyped {
            return Ok(Err(
                "端末に /tasks を入力できなかったため、止められませんでした。".into()
            ));
        }
        Ok(
            match self.wait_tasks(terminal, |d| d.is_some(), Duration::from_secs(3)).await {
                Tasks::Shown(Some(d)) => Ok(d),
                _ => Err("Claude Code のタスクの一覧が開かなかったため、止められませんでした。".into()),
            },
        )
    }

    /// Moves the cursor of the list of background tasks to `row`, one key at a time, looking after each. `moved`: x has
    /// stopped a task in this list already. The list then shows the cursor on the next row, but x goes to the stopped
    /// task until the cursor moves (Claude Code 2.1.325), so a cursor already on the row is moved off it and back (the
    /// last row is "Earlier in this session", never a task).
    async fn select_task_row(&self, terminal: &str, row: &TaskRow, moved: bool) -> Result<bool, String> {
        let same = |r: &TaskRow| r.label == row.label && r.group == row.group && r.state == row.state;
        let mut keyed = false;
        for _ in 0..MAX_TASK_MOVES {
            let Some(TasksDialog::List { rows, .. }) = self.read_tasks(terminal).await else {
                return Ok(false);
            };
            let Some(to) = rows.iter().position(same) else {
                return Ok(false);
            };
            if rows[to].selected && (keyed || !moved) {
                return Ok(true);
            }
            // No row has the cursor: it is on "Earlier in this session", under the tasks.
            let key = match rows.iter().position(|r| r.selected) {
                Some(at) if at == to => "Down",
                Some(at) if at < to => "Down",
                _ => "Up",
            };
            self.l().terminals.keys(terminal, &[key]).await?;
            keyed = true;
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(false)
    }

    async fn read_tasks(&self, terminal: &str) -> Option<TasksDialog> {
        let s = self.l().terminals.screen(terminal).await.ok()?;
        tasks_dialog(&s.plain)
    }

    /// Waits until the list of background tasks (None: none open) is as `done` says.
    async fn wait_tasks(&self, terminal: &str, done: impl Fn(Option<&TasksDialog>) -> bool, ms: Duration) -> Tasks {
        let step = Duration::from_millis(150);
        let mut waited = Duration::ZERO;
        while waited < ms {
            tokio::time::sleep(step).await;
            waited += step;
            let Ok(s) = self.l().terminals.screen(terminal).await else {
                continue;
            };
            let d = tasks_dialog(&s.plain);
            if done(d.as_ref()) {
                return Tasks::Shown(d);
            }
        }
        Tasks::TimedOut
    }
}

/// The row of the list of background tasks that shows `task`, or why none can be told (None: none is listed).
fn row_of_task(active: &[TaskRow], task: &BackgroundTask, known: &[BackgroundTask]) -> Result<Option<TaskRow>, String> {
    let texts = [task.command.as_deref(), Some(task.title.as_str())];
    let mut rows: Vec<&TaskRow> = active.iter().filter(|r| task_row_shows(r, &texts)).collect();
    // A label that is not the task's own text: the only task of its kind on both sides is the same task.
    if rows.is_empty() {
        let of_kind: Vec<&TaskRow> = active.iter().filter(|r| task_row_kind(r) == Some(task.kind)).collect();
        if of_kind.len() == 1 && known.iter().filter(|x| x.kind == task.kind).count() == 1 {
            rows = of_kind;
        }
    }
    match rows.len() {
        0 => Err("Claude Code のタスクの一覧に、このタスクが見つかりませんでした。もう終わっているかもしれません。".into()),
        1 => Ok(Some(rows[0].clone())),
        _ => Err(
            "Claude Code のタスクの一覧で、このタスクをほかと見分けられませんでした。端末で /tasks から止めてください。".into(),
        ),
    }
}

/// What kind of task a row is: by the list's heading, else by the task it shows.
fn kind_of_row(row: &TaskRow, known: &[BackgroundTask]) -> Option<BackgroundTaskKind> {
    task_row_kind(row).or_else(|| {
        known
            .iter()
            .find(|x| task_row_shows(row, &[x.command.as_deref(), Some(x.title.as_str())]))
            .map(|x| x.kind)
    })
}
