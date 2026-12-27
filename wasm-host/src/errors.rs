// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Why a plugin does not run, as the hosts keep it.
use wasmtime::{Error, Trap, WasmBacktrace};

use crate::watch::{COPIED_TOO_MUCH, MEMORY_EXCEEDED, TIMED_OUT, copied_too_much};

/// The most of an error in plugin.status, in characters: gasho-hub keeps no more. plugin.status is of every plugin: the
/// error of one is not to make it too large to send.
pub const MAX_ERROR: usize = 2000;

/// An error as plugin.status and the log have it: MAX_ERROR characters at most.
pub fn cut(error: &str) -> &str {
    error.char_indices().nth(MAX_ERROR).map_or(error, |(i, _)| &error[..i])
}

/// Why a part stopped, or did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Why {
    /// For the person: plugin.status, the answers to the calls, the screens.
    pub said: String,
    /// For the log: all that is known, with where in the part it was when its code trapped.
    pub logged: String,
}

impl Why {
    /// Of a part whose code ended with `e`. `exceeded`: `Limits::exceeded` of its store; `cut`: `Watch::cut`.
    pub fn ended(e: &Error, exceeded: bool, cut: bool) -> Self {
        if exceeded {
            MEMORY_EXCEEDED.into()
        } else if cut {
            TIMED_OUT.into()
        } else if copied_too_much(e) {
            COPIED_TOO_MUCH.into()
        } else {
            Self {
                said: trapped(e),
                logged: format!("{e:#}"),
            }
        }
    }

    /// Of a component that could not be instantiated: as `ended` when its own code ran and trapped; otherwise what it
    /// lacks.
    pub fn not_started(e: &Error, exceeded: bool, cut: bool) -> Self {
        if e.is::<Trap>() || e.is::<WasmBacktrace>() {
            Self::ended(e, exceeded, cut)
        } else {
            format!("component を始められませんでした：{e:#}").into()
        }
    }
}

impl From<String> for Why {
    fn from(why: String) -> Self {
        Self {
            said: why.clone(),
            logged: why,
        }
    }
}

impl From<&str> for Why {
    fn from(why: &str) -> Self {
        why.to_string().into()
    }
}

/// A trap (a panic is one) in one line: its innermost cause, without where in the part it was.
fn trapped(e: &Error) -> String {
    let cause = e.root_cause().to_string();
    let cause = cause.lines().next().unwrap_or_default();
    format!("プラグインの中でエラーが起きたので、止まりました（{cause}）。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_cut_only_when_it_is_long() {
        assert_eq!(cut(""), "");
        assert_eq!(cut("offline"), "offline");
        let most = "長".repeat(MAX_ERROR);
        assert_eq!(cut(&most), most);
        assert_eq!(cut(&format!("{most}い")), most);
    }
}
