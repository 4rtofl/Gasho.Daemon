// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the screens read of the log of this gasho-daemon (log.get, 4rtofl/Gasho.Epic#2233, docs/logs.md): a page of its
// files (../runlog.rs), read by the crate gasho-log in a thread of its own. Neither what was asked for nor why it was
// refused is logged: a screen that shows the log would fill it.
use std::io;
use std::sync::{Arc, OnceLock};

use gasho_log::{Level, Line, Page, Pages, Query};
use gasho_protocol::{DaemonToHub, HubToDaemon, Int, LogLevel, LogLine, LogRefusal};
use tokio::sync::oneshot;

use super::{Daemon, spawn};

/// The log that is read: that of this process, unless a test gave another. None when it keeps none.
#[derive(Default)]
pub(crate) struct Logs(OnceLock<Option<Pages>>);

impl Logs {
    fn pages(&self) -> Option<&Pages> {
        let own = || gasho_log::global().map(|l| Pages::new(l.dir(), l.redactor().clone()));
        self.0.get_or_init(own).as_ref()
    }

    #[cfg(test)]
    fn read_with(&self, dir: std::path::PathBuf, redactor: gasho_log::Redactor) {
        assert!(
            self.0.set(Some(Pages::new(dir, redactor))).is_ok(),
            "it has read already"
        );
    }
}

fn level_of(level: LogLevel) -> Option<Level> {
    match level {
        LogLevel::Error => Some(Level::Error),
        LogLevel::Warn => Some(Level::Warn),
        LogLevel::Info => Some(Level::Info),
        LogLevel::Debug => Some(Level::Debug),
        LogLevel::Unrecognized => None,
    }
}

fn line_of(line: Line) -> Option<LogLine> {
    Some(LogLine {
        at: Int(line.at_ms()?),
        level: match line.level {
            Level::Error => LogLevel::Error,
            Level::Warn => LogLevel::Warn,
            Level::Info => LogLevel::Info,
            Level::Debug => LogLevel::Debug,
        },
        source: Some(line.from),
        text: line.text,
    })
}

/// What is read; None when it cannot be asked for so.
fn query_of(ask: HubToDaemon) -> Option<Query> {
    let HubToDaemon::LogGet {
        cursor,
        level,
        limit,
        since,
        text,
        until,
        ..
    } = ask
    else {
        return None;
    };
    let min_level = match level {
        Some(level) => Some(level_of(level)?),
        None => None,
    };
    Some(Query {
        since_ms: since.map(|t| t.0),
        until_ms: until.map(|t| t.0),
        min_level,
        ..Query::asked(cursor.as_deref(), text, limit.0)?
    })
}

fn refused(request_id: String, reason: LogRefusal) -> DaemonToHub {
    let error = match reason {
        LogRefusal::Invalid => "読むものの指定が正しくありません。",
        LogRefusal::Off => "この gasho-daemon は、ログを残さない設定です。",
        LogRefusal::Timeout => "読むのを待っているものが多すぎます。少し待ってから、もう一度お試しください。",
        _ => "ログのファイルを読めませんでした。",
    };
    DaemonToHub::LogPage {
        cursor: None,
        error: Some(error.into()),
        lines: Vec::new(),
        reason: Some(reason),
        request_id,
        skipped: None,
    }
}

fn answer(request_id: String, page: io::Result<Page>) -> DaemonToHub {
    let Ok(page) = page else {
        return refused(request_id, LogRefusal::Unreadable);
    };
    DaemonToHub::LogPage {
        cursor: page.next.map(|next| next.to_string()),
        error: None,
        lines: page.lines.into_iter().filter_map(line_of).collect(),
        reason: None,
        request_id,
        skipped: (page.skipped > 0).then_some(Int(page.skipped.into())),
    }
}

impl Daemon {
    /// Answers log.get over `connection`, which it came over, and no other; gives back what is another message.
    pub(super) fn on_log_message(self: &Arc<Self>, connection: u64, m: HubToDaemon) -> Option<HubToDaemon> {
        let HubToDaemon::LogGet { request_id, .. } = &m else {
            return Some(m);
        };
        let id = request_id.clone();
        if let Err(reason) = self.read_log(connection, &id, m) {
            self.hub.answer_over(connection, refused(id, reason));
        }
        None
    }

    fn read_log(self: &Arc<Self>, connection: u64, id: &str, ask: HubToDaemon) -> Result<(), LogRefusal> {
        let q = query_of(ask).ok_or(LogRefusal::Invalid)?;
        let pages = self.logs.pages().ok_or(LogRefusal::Off)?;
        let (read, page) = oneshot::channel();
        let taken = pages.ask(q, move |page| {
            let _ = read.send(page);
        });
        if !taken {
            return Err(LogRefusal::Timeout);
        }
        let id = id.to_string();
        // Sent from this thread, as all else.
        spawn(self, move |d| async move {
            if let Ok(page) = page.await {
                d.hub.answer_over(connection, answer(id, page));
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
