// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the operations log is told of the sessions and the worktrees that a plugin's daemon part changed
// (plugin.operation, plugin API 2.2): what its screens, its tasks and its lifecycle.run changed. The call of a "write"
// method is in the log already: the Gasho server writes it there itself. What a part writes on GitHub: imports.rs.
use futures_util::future::BoxFuture;
use gasho_protocol::DaemonToHub;
use gasho_wasm_host::core::LaunchOptions;
use serde_json::{Value, json};

use super::imports::{PartCtx, SUMMARY_MAX, in_short};
use crate::log;
use crate::util::aside;

/// The plugin API whose parts' changes are told.
const SINCE: &str = "2.2";
const NO_ANSWER: &str = "gasho-daemon が答えませんでした。";

/// Where a change came from. Asked as the import is called, before it waits: the call it comes from runs now.
pub struct Origin {
    /// None: it is not told. Some(None): of no message.
    told: Option<Option<String>>,
}

impl Origin {
    pub fn now(ctx: &PartCtx) -> Self {
        let of = ctx.groups.may_write();
        let logged = of.as_ref().is_some_and(|w| !w.screen);
        let told = (gasho_wasm_host::since(&ctx.api, SINCE) && !logged).then(|| of.map(|w| w.request.clone()));
        Origin { told }
    }
}

/// Runs `change`, whose value is its command.result (an error: why it was not tried), and tells of it when it was done.
/// In a task of its own: it goes on, and is told of, also when the part stops waiting for it. `summary` is asked before,
/// while what goes is still there.
pub async fn changed(
    ctx: &PartCtx,
    origin: Origin,
    summary: impl FnOnce(&PartCtx) -> String,
    change: BoxFuture<'static, Result<Value, String>>,
) -> Result<Value, String> {
    let note = origin.told.map(|request_id| {
        let summary = in_short(&summary(ctx), SUMMARY_MAX);
        let m = DaemonToHub::PluginOperation {
            plugin: ctx.id.clone(),
            request_id,
            summary: summary.clone(),
        };
        (ctx.id.clone(), ctx.send.clone(), summary, m)
    });
    let done = tokio::spawn(async move {
        let r = change.await;
        if let Some((id, send, summary, m)) = note
            && r.as_ref().is_ok_and(|r| r["ok"] == json!(true))
        {
            // Also here: what is done while the Gasho server cannot be reached is not told later.
            log!("plugin {id}: {}", logged(&summary));
            send(m);
        }
        r
    });
    done.await
        .unwrap_or_else(|_| Ok(json!({"ok": false, "error": NO_ANSWER})))
}

pub fn launched(o: &LaunchOptions) -> String {
    format!("セッションを起動：{}", named(o.name.as_deref(), &o.cwd))
}

/// `what` was done with the session `id`.
pub fn of_session(ctx: &PartCtx, what: &str, id: &str) -> String {
    let who = match ctx.host.sessions().into_iter().find(|s| s.id == id) {
        Some(s) => named(s.title.or(s.name).as_deref(), &s.cwd),
        None => id.to_string(),
    };
    format!("{what}：{who}")
}

pub fn worktree_removed(ctx: &PartCtx, path: &str, branch: Option<&str>) -> String {
    let there = ctx.host.worktrees().into_iter().find(|w| w.path == path);
    match there.and_then(|w| w.branch).as_deref().or(branch) {
        Some(b) => format!("worktree を削除：{path}（{b}）"),
        None => format!("worktree を削除：{path}"),
    }
}

/// `summary` in the log: a session is told by its name, which the files of the log do not keep, and its folder.
fn logged(summary: &str) -> String {
    if summary.starts_with("worktree ") {
        return summary.into();
    }
    let (what, who) = summary.split_once('：').unwrap_or(("", summary));
    match who.rsplit_once('（') {
        Some((name, cwd)) => format!("{what}：{}（{cwd}", aside(name)),
        None => format!("{what}：{}", aside(who)),
    }
}

fn named(name: Option<&str>, cwd: &str) -> String {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n}（{cwd}）"),
        None => cwd.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_has_what_was_done_and_where_and_its_files_not_the_name_of_the_session() {
        let of = |name: Option<&str>| {
            let line = launched(&LaunchOptions {
                cwd: "/src/app".into(),
                name: name.map(String::from),
                ..Default::default()
            });
            (crate::util::shown(&line), crate::util::kept(&line))
        };
        let told = |who: &str| format!("セッションを起動：{who}");
        assert_eq!(
            of(Some("#7 を（急いで）レビュー")),
            (told("#7 を（急いで）レビュー（/src/app）"), told("…（/src/app）"))
        );
        // Without a name, the folder stands for it.
        assert_eq!(of(None), (told("/src/app"), told("/src/app")));
    }
}
