// `gasho-daemon account` (4rtofl/Gasho.Epic#715): adds, lists and removes the API connections, accounts of Claude Code
// that reach an Anthropic-compatible API (accounts/api.rs), through the control socket (account.*), so that the daemon
// that runs the sessions takes the change at once. The API key is read from a file or standard input: given as an
// argument, it would be seen in the list of processes and kept in the shell's history.
use serde_json::{Value, json};

use crate::control::{ReadText, Request};

pub const ACCOUNT_USAGE: &str =
    "  account list                                     list Claude Code's accounts as JSON: an API connection says its
                                                   name and model, never its URL nor its key, and active: false while
                                                   the Beta features api-accounts and session-accounts are not both
                                                   enabled for this gasho-daemon (it is used only while they are)
  account add-api --name NAME --url URL --model MODEL [--context-tokens N] (--key-file FILE | --key-stdin)
                                                   save an API connection (an Anthropic-compatible API at URL, with the
                                                   API key read from FILE or standard input) as an account of Claude
                                                   Code; `session launch --account ID` starts a session with it. URL is
                                                   https, or http to this machine, a private or a Tailscale address.
                                                   --context-tokens: the model's context window. Prints it as JSON
  account remove <ID>                              remove an API connection with its key; refused while a session, also
                                                   a hibernated one, runs with it";

/// What `gasho-daemon account` needs: the control socket, the key's file or standard input, and where to print.
pub struct AccountCliIo<'a> {
    pub request: Request<'a>,
    pub read_file: ReadText<'a>,
    pub read_stdin: ReadText<'a>,
    pub out: Box<dyn Fn(&str) + 'a>,
    /// Says what to know besides (stderr).
    pub note: Box<dyn Fn(&str) + 'a>,
}

const VALUED: [&str; 5] = ["--name", "--url", "--model", "--context-tokens", "--key-file"];

fn usage() -> String {
    format!("usage: gasho-daemon\n{ACCOUNT_USAGE}")
}

const INACTIVE: &str = "The Beta features api-accounts and session-accounts are not both enabled for this gasho-daemon: its API connections are not used until they are (turn them on in Gasho's \"Beta 機能\").";

pub async fn account_command(args: &[String], io: &AccountCliIo<'_>) -> Result<(), String> {
    let call = |req: Value| async move {
        let r = (io.request)(req).await?;
        if r.get("ok") != Some(&Value::Bool(true)) {
            return Err(r
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("no answer")
                .to_string());
        }
        Ok::<Value, String>(r)
    };
    let (sub, rest) = match args.split_first() {
        Some((s, rest)) => (s.as_str(), rest),
        None => return Err(usage()),
    };
    let mut values = serde_json::Map::new();
    let mut key_stdin = false;
    let mut words = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if a == "--key-stdin" {
            key_stdin = true;
        } else if a == "--key" || a.starts_with("--key=") {
            return Err("the API key is not taken as an argument: give --key-file FILE or --key-stdin".into());
        } else if let Some(k) = VALUED.iter().find(|k| a == **k || a.starts_with(&format!("{k}="))) {
            let v = match a.split_once('=') {
                Some((_, v)) => v.to_string(),
                None => {
                    i += 1;
                    rest.get(i).cloned().ok_or(format!("{k} needs a value"))?
                }
            };
            if values.insert(k[2..].to_string(), json!(v)).is_some() {
                return Err(format!("{k} is given twice"));
            }
        } else if a.starts_with("--") {
            return Err(format!("unknown option: {a}\n{}", usage()));
        } else {
            words.push(a.to_string());
        }
        i += 1;
    }
    let get = |k: &str| values.get(k).and_then(Value::as_str);
    let shown = match sub {
        "list" => {
            if !words.is_empty() || !values.is_empty() || key_stdin {
                return Err(usage());
            }
            let r = call(json!({ "op": "account.list" })).await?;
            let accounts = r.get("accounts").cloned().unwrap_or(json!([]));
            let inactive = accounts
                .as_array()
                .is_some_and(|a| a.iter().any(|a| a.get("active") == Some(&Value::Bool(false))));
            if inactive {
                (io.note)(INACTIVE);
            }
            accounts
        }
        "add-api" => {
            if !words.is_empty() {
                return Err(usage());
            }
            let name = get("name").ok_or("--name is needed")?;
            let url = get("url").ok_or("--url is needed")?;
            let model = get("model").ok_or("--model is needed")?;
            let key = match (get("key-file"), key_stdin) {
                (Some(f), false) => (io.read_file)(f)?,
                (None, true) => (io.read_stdin)("-")?,
                _ => return Err("give the API key with either --key-file FILE or --key-stdin".into()),
            };
            let mut req = json!({ "op": "account.add-api", "name": name, "url": url, "model": model, "key": key });
            if let Some(n) = get("context-tokens") {
                let n: u64 = n
                    .parse()
                    .map_err(|_| format!("--context-tokens must be a whole number, not {n}"))?;
                req["contextTokens"] = json!(n);
            }
            let r = call(req).await?;
            if r.get("active") == Some(&Value::Bool(false)) {
                (io.note)(INACTIVE);
            }
            r.get("account").cloned().unwrap_or_else(|| json!({ "id": r["id"] }))
        }
        "remove" => {
            let [id] = words.as_slice() else {
                return Err(format!("account remove needs the API connection's id\n{}", usage()));
            };
            if !values.is_empty() || key_stdin {
                return Err(usage());
            }
            call(json!({ "op": "account.remove", "id": id })).await?;
            json!({ "id": id, "removed": true })
        }
        _ => return Err(usage()),
    };
    (io.out)(&serde_json::to_string_pretty(&shown).unwrap_or_default());
    Ok(())
}

#[cfg(test)]
mod tests;
