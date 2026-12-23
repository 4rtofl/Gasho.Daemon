// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Whether a session's agent may open and operate a site: decided here, for the browser of one session. This working
// server itself (address::is_local) is never asked about; any other site is, by a question among the session's
// permissionRequests. The answers are kept in memory only, and go with the session's browser:
//   "allow": while the tab is at the site (Tab::once);
//   "always": for the rest of the session;
//   "deny": not opened, and not asked again until the agent's turn is over.
// An answer counts though the call that asked has stopped waiting: the session is told of it.
// Only the person's answers, which the Gasho server relays, change any of it: the agent's tools cannot.
use std::collections::{HashMap, HashSet};

use gasho_protocol::{BrowserAsk, Int, PermissionDecision, PermissionRequestInfo};
use indexmap::IndexMap;

use super::{address, unique};
use crate::util::now_ms;

/// How the ID of a question asked here starts: an answer to it (permission.answer) is the browser's.
pub const QUESTION_PREFIX: &str = "browser-";
const QUESTION_TOOL: &str = "Gasho のブラウザーの道具";

/// What is said of a site that a tab is to go to, or is at.
#[derive(Debug, PartialEq)]
pub enum May {
    Yes,
    /// The person is asked: the question's ID.
    Asked(String),
    /// The person said no in this turn, with these words.
    No(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Given {
    Once,
    Always,
    Denied(Option<String>),
}

/// An answer of the person's.
#[derive(Clone, Debug, PartialEq)]
pub struct Answered {
    /// The questions it answers, each with the tab it was about.
    pub of: Vec<(String, String)>,
    pub site: String,
    pub given: Given,
    /// The call that asked had stopped waiting: the session is to be told.
    pub late: bool,
}

impl Answered {
    /// What the session is told of an answer that came late.
    pub fn line(&self) -> String {
        let site = &self.site;
        let what = match &self.given {
            Given::Once => "許しました。もう一度 browser_read を呼ぶと、続けられます".to_string(),
            Given::Always => {
                "このセッションのあいだ許しました。もう一度 browser_read を呼ぶと、続けられます".to_string()
            }
            Given::Denied(None) => "断りました".to_string(),
            Given::Denied(Some(words)) => format!("断りました（「{}」）", crate::util::clip(words, 500)),
        };
        format!("（Gasho）利用者が、{site} をブラウザーで開いて操作することを{what}。")
    }
}

/// The sites a tab's agent may see now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Allowed {
    always: HashSet<String>,
    once: Vec<String>,
}

impl Allowed {
    pub fn has(&self, site: &str) -> bool {
        address::is_local(site) || self.always.contains(site) || self.once.iter().any(|s| s == site)
    }
}

struct Asked {
    info: PermissionRequestInfo,
    site: String,
    tab: String,
    late: bool,
}

#[derive(Default)]
pub struct Leave {
    always: HashSet<String>,
    denied: HashMap<String, Option<String>>,
    asked: IndexMap<String, Asked>,
}

impl Leave {
    /// What a tab that was given `once` may see.
    pub fn allowed(&self, once: &[String]) -> Allowed {
        Allowed {
            always: self.always.clone(),
            once: once.to_vec(),
        }
    }

    /// Whether the agent may have `tab` at `site`; asks when nobody has said.
    pub fn may(&mut self, site: &str, tab: &str, once: &[String]) -> May {
        if self.allowed(once).has(site) {
            return May::Yes;
        }
        if let Some(words) = self.denied.get(site) {
            return May::No(words.clone());
        }
        if let Some((id, a)) = self.asked.iter_mut().find(|(_, a)| a.site == site && a.tab == tab) {
            a.late = false;
            return May::Asked(id.clone());
        }
        let id = format!("{QUESTION_PREFIX}{}", unique());
        let info = PermissionRequestInfo {
            always: Some(format!("このセッションのあいだ、{site} をブラウザーで開いて操作する")),
            answer_as_message: None,
            at: Int(now_ms()),
            browser: Some(BrowserAsk { site: site.into() }),
            id: id.clone(),
            input: String::new(),
            plan: None,
            questions: None,
            screen: None,
            summary: Some(format!("{site} をブラウザーで開いて操作する")),
            tool_name: QUESTION_TOOL.into(),
            unanswerable: None,
        };
        let asked = Asked {
            info,
            site: site.into(),
            tab: tab.into(),
            late: false,
        };
        self.asked.insert(id.clone(), asked);
        May::Asked(id)
    }

    pub fn questions(&self) -> Vec<PermissionRequestInfo> {
        self.asked.values().map(|a| a.info.clone()).collect()
    }

    /// Takes the person's answer. Err: why it cannot be taken.
    pub fn answer(
        &mut self,
        id: &str,
        decision: PermissionDecision,
        message: Option<String>,
    ) -> Result<Answered, String> {
        if decision == PermissionDecision::Unrecognized {
            return Err("この答え方は、この版の gasho-daemon には分かりません。".into());
        }
        let Some(a) = self.asked.shift_remove(id) else {
            return Err("この確認には、すでに答えられています。".into());
        };
        let (site, mut late, mut of) = (a.site, a.late, vec![(id.to_string(), a.tab)]);
        let given = match decision {
            PermissionDecision::Always => {
                self.always.insert(site.clone());
                self.denied.remove(&site);
                // It answers the same question about another tab too.
                self.asked.retain(|id, a| {
                    if a.site == site {
                        of.push((id.clone(), a.tab.clone()));
                        late |= a.late;
                    }
                    a.site != site
                });
                Given::Always
            }
            PermissionDecision::Allow => Given::Once,
            _ => {
                let words = message.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
                self.denied.insert(site.clone(), words.clone());
                Given::Denied(words)
            }
        };
        Ok(Answered { of, site, given, late })
    }

    /// Who asked waits no more; the person may still answer.
    pub fn late(&mut self, id: &str) {
        if let Some(a) = self.asked.get_mut(id) {
            a.late = true;
        }
    }

    /// The question is of no use any more.
    pub fn withdraw(&mut self, id: &str) {
        self.asked.shift_remove(id);
    }

    /// The tab is at one of these sites now or about to be, or is gone (none): what was asked about it for another is of
    /// no use any more.
    pub fn moved(&mut self, tab: &str, sites: &[String]) {
        self.asked.retain(|_, a| a.tab != tab || sites.contains(&a.site));
    }

    /// A call waits again for the answer to the question.
    pub fn again(&mut self, id: &str) {
        if let Some(a) = self.asked.get_mut(id) {
            a.late = false;
        }
    }

    /// The question that a call waits for, and its site.
    pub fn asking(&self) -> Option<(String, String)> {
        let (id, a) = self.asked.iter().find(|(_, a)| !a.late)?;
        Some((id.clone(), a.site.clone()))
    }

    pub fn has(&self, id: &str) -> bool {
        self.asked.contains_key(id)
    }

    /// The questions that a call waits for now, which ends without their answers.
    pub fn give_up(&mut self) {
        self.asked.retain(|_, a| a.late);
    }

    /// The agent's turn is over: in the next one, what was denied may be asked again.
    pub fn turn_over(&mut self) {
        self.denied.clear();
    }
}

#[cfg(test)]
mod tests;
