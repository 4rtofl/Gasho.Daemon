// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The models as Claude Code's /model picker names them on this machine (models.json in the state folder, in the form
// the TypeScript gasho-daemon writes): read from a picker on screen, and, when they are unknown or a day old, by opening
// one idle session's picker and closing it again (Esc) without changing anything (the parts of daemon.ts for them).
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{CatalogModel, Int, ModelOption, SessionModel, SessionStatus};

use crate::daemon::Daemon;
use crate::dialogs::picker_matches;
use crate::launch::TypeResult;
use crate::log;
use crate::machine::Models;
use crate::model_catalog::{ALIASES, alias};
use crate::screen::{PickerOption, model_picker_options, switch_question, typed_in_box};
use crate::util::{aside, by_name, now_ms};

/// How long the model names read from the /model picker are trusted before an idle session is asked again.
const MODELS_MAX_AGE_MS: i64 = 24 * 3_600_000;
/// At most one look at the /model picker just to read the model names, per this interval.
const MODELS_PROBE_INTERVAL_MS: i64 = 10 * 60_000;
/// A session is used to read the model names only once it has run this long (Claude Code has finished starting).
const PROBE_MIN_AGE_MS: i64 = 30_000;
/// After a look at the model names whose "/model" was not taken in time, how long to watch for the picker it opens.
const LATE_PICKER_WATCH_MS: i64 = 5 * 60_000;
/// How long to watch for a /model picker that Claude Code may still open (see close_late_picker).
const LATE_PICKER_WAIT: Duration = Duration::from_secs(10);

/// The models of the /model picker by Claude Code's names: "Opus 5.5", and for "default" the model it stands for
/// ("Sonnet 5.5"), read from the start of its description.
pub fn picker_catalog(options: &[PickerOption]) -> Vec<ModelOption> {
    let mut out = Vec::new();
    for a in ALIASES {
        let id = SessionModel(a.into());
        let Some(o) = options.iter().find(|x| picker_matches(&x.label, &id)) else {
            continue;
        };
        let name = if a == "default" {
            o.detail
                .as_deref()
                .and_then(|d| d.split('·').next())
                .map(|n| crate::js::trim(n).to_string())
                .unwrap_or_default()
        } else {
            o.label.clone()
        };
        out.push(ModelOption {
            id,
            name: if name.is_empty() { o.label.clone() } else { name },
        });
    }
    out
}

/// The name the account's list of Claude Code's models (`catalog`, model_catalog.rs) gives a model, when it has it.
fn catalog_name(catalog: Option<&[CatalogModel]>, model: &SessionModel) -> Option<String> {
    catalog?
        .iter()
        .find(|m| m.value == model.as_str())
        .map(|m| m.display_name.clone())
}

/// The name of a model for messages: the picker's name with its version when known ("Opus 5.5"; modelName in
/// daemon.ts), else the account's list's. Another of Claude Code's models (4rtofl/Gasho.Epic#1159) by the list's name
/// ("Mythos 5.2"), else by its value.
pub fn model_name(models: Option<&Models>, catalog: Option<&[CatalogModel]>, model: &SessionModel) -> String {
    let kind = match alias(model) {
        Some("default") => return "既定のモデル".into(),
        Some("opus") => "Opus",
        Some("fable") => "Fable",
        Some("sonnet") => "Sonnet",
        Some(_) => "Haiku",
        None => return catalog_name(catalog, model).unwrap_or_else(|| model.to_string()),
    };
    models
        .and_then(|m| m.options.iter().find(|o| &o.id == model))
        .map(|o| o.name.clone())
        .or_else(|| catalog_name(catalog, model))
        .unwrap_or_else(|| kind.to_string())
}

/// Whether the session already uses the model asked for: its name ("Opus 5.5") is the one the picker gives for that
/// model, else the account's list (for another of Claude Code's models, only the list). A session on another version
/// ("Opus 4.6") is switched. "default" always switches: the session's name does not say whether it follows the default
/// (sameModel in daemon.ts).
pub fn same_model(
    models: Option<&Models>,
    catalog: Option<&[CatalogModel]>,
    current: Option<&str>,
    model: &SessionModel,
) -> bool {
    let Some(current) = current.filter(|c| !c.is_empty()) else {
        return false;
    };
    if model.as_str() == "default" {
        return false;
    }
    let picker = alias(model).and_then(|_| {
        models
            .and_then(|m| m.options.iter().find(|o| &o.id == model))
            .map(|o| o.name.clone())
    });
    let Some(name) = picker.or_else(|| catalog_name(catalog, model)) else {
        return false;
    };
    let current = regex::Regex::new(r"(?i)\s*\(default\)\s*$")
        .expect("a pattern")
        .replace(current, "");
    name.to_lowercase() == current.to_lowercase()
}

/// What a look at the model names came to.
#[derive(Debug, PartialEq)]
enum Probe {
    Read,
    NotRead,
    /// Claude Code did not take the Enter of "/model" in time, and may still open the picker.
    Unsure,
}

impl Daemon {
    /// Keeps the model names read from a /model picker on screen, and tells the Gasho server. A list with fewer models
    /// than a recent one is not taken (part of the picker may have been cut off). Returns whether the names were taken.
    pub(crate) async fn remember_models(&self, screen: &str) -> bool {
        let options = picker_catalog(&model_picker_options(screen));
        if options.is_empty() {
            return false;
        }
        let now = now_ms();
        let models = {
            let mut s = self.state.lock().unwrap();
            if let Some(kept) = &s.models
                && now - kept.at.0 < MODELS_MAX_AGE_MS
                && options.len() < kept.options.len()
            {
                return false;
            }
            let models = Models { at: Int(now), options };
            s.models = Some(models.clone());
            models
        };
        let text = serde_json::json!({ "at": models.at, "options": models.options });
        let file = self.cfg.state_dir.join("models.json");
        let _ = crate::terminal::write_private(&file, &format!("{text}\n"));
        self.emit_capabilities();
        true
    }

    /// A /model picker may still open in this session from a look at the model names: watched until then.
    pub(crate) fn forget_late_picker(&self, session_id: &str) {
        self.launched.asleep.late_picker.lock().unwrap().remove(session_id);
    }

    /// The session went on under another id (/clear).
    pub(crate) fn move_late_picker(&self, from: &str, to: &str) {
        let mut late = self.launched.asleep.late_picker.lock().unwrap();
        if let Some(v) = late.remove(from) {
            late.insert(to.into(), v);
        }
    }

    /// Closes a /model picker that a look at the model names opened late (see probe_models_in), while it is watched
    /// for. A picker opened by someone at the session's terminal is left alone after that.
    pub(crate) async fn close_probe_picker(&self, session_id: &str, terminal: &str, screen: &str) {
        let until = self
            .launched
            .asleep
            .late_picker
            .lock()
            .unwrap()
            .get(session_id)
            .copied();
        let Some(until) = until else { return };
        if now_ms() > until {
            self.forget_late_picker(session_id);
            return;
        }
        if model_picker_options(screen).is_empty() && switch_question(screen).is_none() {
            return;
        }
        self.forget_late_picker(session_id);
        if !self.launched.flushing.lock().unwrap().insert(terminal.into()) {
            return;
        }
        if let Err(e) = self.close_picker(terminal).await {
            log!(
                "could not close the /model picker in {} {e}",
                crate::util::terminal_label(terminal),
                e = aside(&e)
            );
        }
        self.launched.flushing.lock().unwrap().remove(terminal);
    }

    /// When the model names are unknown or old, the /model picker of the newest session that has been running for a
    /// while and is idle is opened and closed again to read them: its conversation is the shortest, so the /model note
    /// disturbs the least, and its Claude Code has finished starting. Not one whose terminal did not answer this
    /// refresh (`unanswered`): the reads before typing wait for it far longer, and the refresh with them.
    pub(crate) async fn probe_models_when_stale(self: &Arc<Self>, unanswered: &HashSet<String>) {
        let now = now_ms();
        let stale = self
            .state
            .lock()
            .unwrap()
            .models
            .as_ref()
            .is_none_or(|m| now - m.at.0 > MODELS_MAX_AGE_MS);
        if !stale || now < *self.launched.asleep.next_models_probe.lock().unwrap() {
            return;
        }
        let idle = {
            let flushing = self.launched.flushing.lock().unwrap().clone();
            let tracked = self.state.lock().unwrap().tracked.clone();
            let mg = self.managed();
            let mut all: Vec<_> = mg.all().collect();
            all.sort_by_key(|m| std::cmp::Reverse(m.launched_at.0));
            all.into_iter()
                .find(|m| {
                    m.hibernated.is_none()
                        && now - m.launched_at.0 > PROBE_MIN_AGE_MS
                        && tracked.get(&m.session_id).map(|i| i.status) == Some(SessionStatus::Idle)
                        && mg.pending(&m.session_id) == 0
                        && !flushing.contains(&m.terminal)
                        && !unanswered.contains(&m.terminal)
                        && !m.account.as_deref().is_some_and(|a| self.accounts.is_api(a))
                })
                .map(|m| (m.session_id.clone(), m.terminal.clone(), m.pid.0, m.name.clone()))
        };
        if let Some((id, terminal, pid, name)) = idle {
            self.probe_models_in(&id, &terminal, pid, &name).await;
        }
    }

    /// Reads the model names in a session's /model picker (opened and closed again); nothing else types meanwhile. Not
    /// while someone is typing in the session's terminal (their text would be erased). After a failure, the next try
    /// waits as long as the names are trusted: a picker that could not be read once is likely to stay so.
    async fn probe_models_in(&self, id: &str, terminal: &str, pid: i64, name: &str) {
        if !self.launched.flushing.lock().unwrap().insert(terminal.into()) {
            return;
        }
        *self.launched.asleep.next_models_probe.lock().unwrap() = now_ms() + MODELS_PROBE_INTERVAL_MS;
        let r = async {
            if self.current_status(pid).await != Some(SessionStatus::Idle) {
                return Ok(Probe::Read);
            }
            if typed_in_box(&self.launched.terminals.screen(terminal).await?).as_deref() != Some("") {
                return Ok(Probe::Read);
            }
            self.probe_models(terminal).await
        }
        .await;
        match r {
            Ok(Probe::Read) => {}
            Ok(probe) => {
                *self.launched.asleep.next_models_probe.lock().unwrap() = now_ms() + MODELS_MAX_AGE_MS;
                log!(
                    "could not read the model names in {}; trying again in a day",
                    by_name(name, id)
                );
                // The picker may open later still; it is closed when it does (see close_probe_picker).
                if probe == Probe::Unsure {
                    self.launched
                        .asleep
                        .late_picker
                        .lock()
                        .unwrap()
                        .insert(id.into(), now_ms() + LATE_PICKER_WATCH_MS);
                }
            }
            Err(e) => {
                *self.launched.asleep.next_models_probe.lock().unwrap() = now_ms() + MODELS_MAX_AGE_MS;
                log!(
                    "could not read the model names in {} {e}",
                    by_name(name, id),
                    e = aside(&e)
                );
            }
        }
        self.launched.flushing.lock().unwrap().remove(terminal);
    }

    /// Opens the /model picker only to read the model names, and closes it again without changing anything (Esc).
    async fn probe_models(&self, terminal: &str) -> Result<Probe, String> {
        match self.type_input(terminal, "/model", false, false, None).await? {
            TypeResult::NotTyped => return Ok(Probe::NotRead),
            TypeResult::Unsure => {
                self.close_late_picker(terminal).await?;
                return Ok(Probe::Unsure);
            }
            TypeResult::Sent => {}
        }
        let opened = self
            .wait_screen(
                terminal,
                |s| !model_picker_options(&s.plain).is_empty(),
                Duration::from_secs(3),
                Duration::from_millis(200),
            )
            .await;
        let read = match opened {
            Some(s) => self.remember_models(&s.plain).await,
            None => false,
        };
        self.close_picker(terminal).await?;
        Ok(if read { Probe::Read } else { Probe::NotRead })
    }

    /// After "/model" came back unsure from type_input, Claude Code may still open the picker: closed if it does.
    pub(crate) async fn close_late_picker(&self, terminal: &str) -> Result<(), String> {
        let opened = self
            .wait_screen(
                terminal,
                |s| !model_picker_options(&s.plain).is_empty() || switch_question(&s.plain).is_some(),
                LATE_PICKER_WAIT,
                Duration::from_millis(200),
            )
            .await;
        if opened.is_some() {
            self.close_picker(terminal).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(label: &str, detail: Option<&str>) -> PickerOption {
        PickerOption {
            label: label.into(),
            detail: detail.map(String::from),
            cursor: false,
            current: false,
        }
    }

    fn model(v: &str) -> SessionModel {
        SessionModel(v.into())
    }

    #[test]
    fn the_pickers_models_are_named_as_claude_code_names_them_and_default_by_the_model_it_stands_for() {
        let options = [
            option("Default (recommended)", Some("Sonnet 5.5 · Best for everyday tasks")),
            option("Opus 5.5", Some("Most capable")),
            option("Haiku 5.5", None),
            option("Opus 4.6 (1M context)", None),
        ];
        assert_eq!(
            picker_catalog(&options),
            [
                ModelOption {
                    id: model("default"),
                    name: "Sonnet 5.5".into()
                },
                ModelOption {
                    id: model("opus"),
                    name: "Opus 5.5".into()
                },
                ModelOption {
                    id: model("haiku"),
                    name: "Haiku 5.5".into()
                },
            ]
        );
        // Without a description, "default" keeps the picker's label.
        assert_eq!(
            picker_catalog(&[option("Default", None)]),
            [ModelOption {
                id: model("default"),
                name: "Default".into()
            }]
        );
        assert!(picker_catalog(&[]).is_empty());
        // The other models of an open "More models" are not among the five.
        let options = crate::screen::model_picker_options(crate::screen::tests::PICKER_OTHERS_2_1_353);
        assert_eq!(
            picker_catalog(&options)
                .iter()
                .map(|o| o.id.as_str())
                .collect::<Vec<_>>(),
            ["default", "opus", "fable", "sonnet", "haiku"]
        );
    }

    #[test]
    fn a_model_is_named_and_compared_by_the_pickers_names_once_they_are_known() {
        let models = Models {
            at: Int(1),
            options: vec![
                ModelOption {
                    id: model("default"),
                    name: "Sonnet 5.5".into(),
                },
                ModelOption {
                    id: model("opus"),
                    name: "Opus 5.5".into(),
                },
            ],
        };
        assert_eq!(model_name(Some(&models), None, &model("opus")), "Opus 5.5");
        assert_eq!(model_name(Some(&models), None, &model("haiku")), "Haiku");
        assert_eq!(model_name(None, None, &model("opus")), "Opus");
        assert_eq!(model_name(Some(&models), None, &model("default")), "既定のモデル");
        assert!(same_model(Some(&models), None, Some("Opus 5.5"), &model("opus")));
        assert!(same_model(
            Some(&models),
            None,
            Some("opus 5.5 (default)"),
            &model("opus")
        ));
        assert!(!same_model(Some(&models), None, Some("Opus 4.6"), &model("opus")));
        assert!(!same_model(Some(&models), None, Some("Sonnet 5.5"), &model("default")));
        assert!(!same_model(None, None, Some("Opus 5.5"), &model("opus")));
        assert!(!same_model(Some(&models), None, None, &model("opus")));
    }

    // 4rtofl/Gasho.Epic#1159
    #[test]
    fn another_of_claude_codes_models_is_named_and_compared_by_the_name_the_accounts_list_gives_it() {
        let catalog = crate::model_catalog::tests::catalog_2_1_353();
        let mythos = model("claude-mythos-5-2");
        assert_eq!(model_name(None, Some(catalog.as_slice()), &mythos), "Mythos 5.2");
        assert_eq!(
            model_name(None, Some(catalog.as_slice()), &model("claude-opus-4-8")),
            "Opus 4.8"
        );
        // Without the list (it could not be read), or one it does not have: its value.
        assert_eq!(model_name(None, None, &mythos), "claude-mythos-5-2");
        assert_eq!(
            model_name(None, Some(catalog.as_slice()), &model("claude-zephyr-9")),
            "claude-zephyr-9"
        );
        assert!(same_model(None, Some(catalog.as_slice()), Some("Mythos 5.2"), &mythos));
        assert!(same_model(
            None,
            Some(catalog.as_slice()),
            Some("mythos 5.2 (default)"),
            &mythos
        ));
        assert!(!same_model(None, Some(catalog.as_slice()), Some("Mythos 5.1"), &mythos));
        assert!(!same_model(None, None, Some("Mythos 5.2"), &mythos));
        // The five by the picker's names, else by the list's ("default" stays the default).
        assert_eq!(model_name(None, Some(catalog.as_slice()), &model("opus")), "Opus 5.5");
        assert!(same_model(
            None,
            Some(catalog.as_slice()),
            Some("Opus 5.5"),
            &model("opus")
        ));
        assert_eq!(
            model_name(None, Some(catalog.as_slice()), &model("default")),
            "既定のモデル"
        );
    }
}
