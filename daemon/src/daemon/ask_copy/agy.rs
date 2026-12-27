// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Antigravity's copy: an `agy acp` of its own, spoken to over its stdin and stdout (ACP: JSON-RPC, a message a line),
// forks the session's saved conversation with session/fork and asks once with session/prompt. agy asks before every
// command (session/request_permission): every request is refused, which fails the tool. The fork is a saved
// conversation from session/fork on, also when it is stopped, so its conversation and its brain/<id>/ are removed
// afterwards (clean).
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::proc::{End, Heard, Proc, collect, keep};
use super::{Failed, Halt, Job, first_line, is_id, not_answered};
use crate::plugin_runs::{RunSpec, STOP};

const MISSING: &str = "Antigravity (agy) が見つかりません（gasho-daemon の GASHO_AGY_BIN）。";
const NO_LOGIN: &str = "このマシンの Antigravity にログインしてから、もう一度覗いてください（agy login）。";
const NO_FORK: &str = "Antigravity がフォークの ID を返しませんでした。";
const CANCELLED: &str = "Antigravity が答えるのを止めました。";
const NOTHING: &str = "Antigravity が何も答えませんでした。";

/// ACP's code of an agent that is not logged in.
const AUTH_REQUIRED: i64 = -32000;
/// How long `agy conversations clean` may take.
const CLEAN: Duration = Duration::from_secs(30);

/// The client side of ACP with one `agy acp`: one request at a time.
struct Acp {
    proc: Proc,
    next: u64,
    /// What came after the last whole line.
    buffer: String,
    /// The results and errors not taken yet, by the ids of their requests.
    answers: HashMap<u64, Result<Value, Failed>>,
    /// How the process ended.
    ended: Option<End>,
    /// The session whose answer is kept, once it is asked.
    answering: Option<String>,
    said: String,
    stderr: String,
}

impl Acp {
    fn write(&self, m: &Value) {
        self.proc.write(format!("{m}\n"));
    }

    /// Sends a request: its id, for `answer`.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Waits for the answer of the request `id`. Let go of, it can be waited for again.
    async fn answer(&mut self, id: u64) -> Result<Value, Failed> {
        loop {
            if let Some(answer) = self.answers.remove(&id) {
                return answer;
            }
            match &self.ended {
                None => {}
                Some(End::NotFound) => return Err(Failed::say(MISSING)),
                Some(End::NotStarted(e)) => return Err(Failed::Log(e.clone())),
                Some(End::Code(code)) => {
                    let why = first_line(&self.stderr).unwrap_or_else(|| {
                        format!("終了コード {}", code.map_or_else(|| "null".into(), |c| c.to_string()))
                    });
                    return Err(Failed::Say(format!("Antigravity が答える前に終わりました（{why}）。")));
                }
            }
            match self.proc.next().await {
                Heard::Stdout(text) => {
                    self.buffer.push_str(&text);
                    while let Some(end) = self.buffer.find('\n') {
                        let line: String = self.buffer.drain(..=end).collect();
                        self.receive(&line);
                    }
                }
                Heard::Stderr(text) => {
                    if self.stderr.len() < 16 * 1024 {
                        self.stderr.push_str(&text);
                    }
                }
                Heard::End(end) => self.ended = Some(end),
            }
        }
    }

    /// Sends a request and waits for its answer, until `halt` says to stop.
    async fn request(&mut self, method: &str, params: Value, halt: &Halt) -> Result<Value, Failed> {
        let id = self.send(method, params);
        tokio::select! {
            biased;
            why = halt.wait() => Err(Failed::Halted(why)),
            answer = self.answer(id) => answer,
        }
    }

    fn receive(&mut self, line: &str) {
        let Ok(m) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let (id, method, params) = (m.get("id"), m["method"].as_str(), &m["params"]);
        match (id, method) {
            (Some(id), None) => {
                let Some(id) = id.as_u64() else { return };
                let answer = match m.get("error").filter(|e| e.is_object()) {
                    None => Ok(m["result"].clone()),
                    Some(e) if e["code"].as_i64() == Some(AUTH_REQUIRED) => Err(Failed::say(NO_LOGIN)),
                    Some(e) => Err(not_answered(
                        first_line(e["message"].as_str().unwrap_or_default()).as_deref(),
                    )),
                };
                self.answers.insert(id, answer);
            }
            (Some(id), Some(method)) => {
                let mut reply = json!({ "jsonrpc": "2.0", "id": id });
                match method {
                    "session/request_permission" => {
                        let reject = params["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .find(|o| o["kind"] == "reject_once")
                            .and_then(|o| o["optionId"].as_str());
                        reply["result"] = match reject {
                            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
                            None => json!({ "outcome": { "outcome": "cancelled" } }),
                        };
                    }
                    "elicitation/create" => reply["result"] = json!({ "action": "decline" }),
                    _ => reply["error"] = json!({ "code": -32601, "message": "Method not found" }),
                }
                self.write(&reply);
            }
            (None, Some("session/update"))
                if self.answering.is_some() && params["sessionId"].as_str() == self.answering.as_deref() =>
            {
                let update = &params["update"];
                if update["sessionUpdate"] == "agent_message_chunk"
                    && let Some(text) = update["content"]["text"].as_str()
                {
                    keep(&mut self.said, text);
                }
            }
            _ => {}
        }
    }

    /// Forks the session and asks the fork.
    async fn talk(&mut self, job: &Job) -> Result<String, Failed> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientInfo": { "name": "gasho-kaimami", "title": "KAIMAMI", "version": "1.0.0" },
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            }),
            &job.halt,
        )
        .await?;

        let asked = self.send(
            "session/fork",
            json!({ "sessionId": job.session_id, "cwd": job.dir, "mcpServers": [] }),
        );
        let mut halted = None;
        let forked = tokio::select! {
            biased;
            why = job.halt.wait() => {
                // agy may have saved the fork already: its id is waited for a little longer, to remove it.
                halted = Some(why);
                tokio::time::timeout(STOP, self.answer(asked)).await.unwrap_or(Err(Failed::Halted(why)))
            }
            forked = self.answer(asked) => forked,
        };
        let forked = forked.map_err(|e| halted.map_or(e, Failed::Halted))?;
        // Never the session itself: what is marked is removed.
        let fork = forked["sessionId"]
            .as_str()
            .filter(|f| is_id(f) && *f != job.session_id);
        let Some(fork) = fork.map(String::from) else {
            return Err(halted.map_or_else(|| Failed::say(NO_FORK), Failed::Halted));
        };
        job.mark(|left| {
            left.agy_conversation = Some(fork.clone());
            left.agy_account = Some(job.account.clone());
        })?;
        if let Some(why) = halted {
            return Err(Failed::Halted(why));
        }

        if let Some(model) = &job.model
            && let Some(config_id) = model_to_set(&forked["configOptions"], model)
        {
            self.request(
                "session/set_config_option",
                json!({ "sessionId": fork, "configId": config_id, "value": model }),
                &job.halt,
            )
            .await?;
        }
        self.answering = Some(fork.clone());
        let answered = self
            .request(
                "session/prompt",
                json!({ "sessionId": fork, "prompt": [{ "type": "text", "text": job.prompt }] }),
                &job.halt,
            )
            .await?;
        if answered["stopReason"] == "cancelled" {
            return Err(Failed::say(CANCELLED));
        }
        let text = self.said.trim();
        if text.is_empty() {
            return Err(Failed::say(NOTHING));
        }
        Ok(text.into())
    }
}

/// The id of the config option that sets the fork's model, when agy offers `model` and the fork is on another.
fn model_to_set(config_options: &Value, model: &str) -> Option<String> {
    let option = config_options.as_array()?.iter().find(|o| o["category"] == "model")?;
    // A list of choices, or of groups of them.
    let offered = option["options"].as_array()?.iter().any(|item| {
        item["options"].as_array().map_or_else(
            || item["value"] == model,
            |group| group.iter().any(|o| o["value"] == model),
        )
    });
    (offered && option["currentValue"] != model).then(|| option["id"].as_str().unwrap_or("model").into())
}

/// Asks a copy of the session with an `agy acp` in the copy's folder, and gives its answer.
pub(super) async fn ask(job: &Job) -> Result<String, Failed> {
    let mut acp = Acp {
        proc: Proc::start(&job.spec, &job.session_id, vec!["acp".into()], &job.dir, true),
        next: 1,
        buffer: String::new(),
        answers: HashMap::new(),
        ended: None,
        answering: None,
        said: String::new(),
        stderr: String::new(),
    };
    let answer = acp.talk(job).await;
    // The conversation is removed after the process ends, so that it does not write it again.
    acp.proc.end().await;
    answer
}

/// Removes the conversation of a fork, and its brain/<id>/ in each of `homes`, which `agy conversations clean` leaves.
pub(super) async fn clean(conversation: &str, spec: &RunSpec, homes: &[PathBuf], dir: &Path) -> Result<(), String> {
    if !is_id(conversation) {
        return Err("not an id".into());
    }
    let args = ["conversations", "clean", "--yes", conversation].map(String::from);
    let halt = Halt {
        until: Instant::now() + CLEAN,
        stops: None,
    };
    match collect(spec, conversation, args.into(), dir, &halt, MISSING).await {
        Ok(ended) if ended.code == Some(0) => {}
        Ok(ended) => return Err(first_line(&ended.stderr).unwrap_or_else(|| format!("exit {:?}", ended.code))),
        Err(e) => return Err(format!("{e:?}")),
    }
    for home in homes {
        let brain = home.join(".gemini/antigravity-cli/brain").join(conversation);
        if let Err(e) = tokio::fs::remove_dir_all(&brain).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.to_string());
        }
    }
    Ok(())
}
