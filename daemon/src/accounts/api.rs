// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The API connections (4rtofl/Gasho.Epic#715): an account of Claude Code that reaches an Anthropic-compatible API at a
// URL with an API key, instead of a claude.ai login. `gasho-daemon account add-api` saves one; its sessions run with
// the URL, the key and the model in their environment. The URL and the key stay on the working server: accounts.json
// keeps the URL, a file of its own (accounts/api-keys/<id>, 0600) the key, and the Gasho server is told only the name
// and the model.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The longest name, in characters.
pub const MAX_NAME: usize = 64;
/// The longest model, in characters.
pub const MAX_MODEL: usize = 200;
/// The longest URL, in bytes.
const MAX_URL: usize = 2048;
/// The longest API key, in bytes.
const MAX_KEY: usize = 4096;
/// The most tokens of a context window an API connection may say.
pub const MAX_CONTEXT_TOKENS: u64 = 100_000_000;

/// What accounts.json keeps of an API connection: all but its key.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiConn {
    pub name: String,
    pub url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
}

impl ApiConn {
    /// Checks what was given to add one (it comes from another process), as it is kept.
    pub fn checked(name: &str, url: &str, model: &str, context_tokens: Option<u64>) -> Result<ApiConn, String> {
        Ok(ApiConn {
            name: text_of(name, MAX_NAME)
                .ok_or(format!("名前は、制御文字を含まない 1〜{MAX_NAME} 文字にしてください。"))?,
            url: url_of(url)?,
            model: text_of(model, MAX_MODEL).ok_or(format!(
                "モデル名は、制御文字を含まない 1〜{MAX_MODEL} 文字にしてください。"
            ))?,
            context_tokens: match context_tokens {
                Some(n) if n == 0 || n > MAX_CONTEXT_TOKENS => {
                    return Err(format!(
                        "コンテキストのトークン数は、1〜{MAX_CONTEXT_TOKENS} にしてください。"
                    ));
                }
                n => n,
            },
        })
    }

    /// Whether what a file holds can be trusted.
    pub fn is_valid(&self) -> bool {
        ApiConn::checked(&self.name, &self.url, &self.model, self.context_tokens).as_ref() == Ok(self)
    }

    /// What its sessions run with besides CLAUDE_CONFIG_DIR: the URL, the key and the model for every model Claude Code
    /// may pick by itself (its subagents', its titles'), and the context window when it was given.
    pub fn env(&self, key: &str) -> Vec<(String, String)> {
        let mut env = vec![
            ("ANTHROPIC_BASE_URL".to_string(), self.url.clone()),
            ("ANTHROPIC_AUTH_TOKEN".to_string(), key.to_string()),
        ];
        for k in [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
        ] {
            env.push((k.to_string(), self.model.clone()));
        }
        if let Some(n) = self.context_tokens {
            env.push(("CLAUDE_CODE_MAX_CONTEXT_TOKENS".to_string(), n.to_string()));
            env.push(("CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(), n.to_string()));
        }
        env
    }
}

/// The logins gasho-daemon's own environment may hold, which a process for an API connection must not take: they would
/// be sent to its URL, or win over its key.
pub const OTHER_LOGINS: [&str; 2] = ["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"];

/// Whether `env` is an API connection's (it sets the URL).
pub fn is_api_env(env: &[(String, String)]) -> bool {
    env.iter().any(|(k, _)| k == "ANTHROPIC_BASE_URL")
}

/// A name or a model: trimmed, 1 to `max` characters, without control characters.
fn text_of(text: &str, max: usize) -> Option<String> {
    let t = text.trim();
    let n = t.chars().count();
    (n >= 1 && n <= max && !t.chars().any(char::is_control)).then(|| t.to_string())
}

/// An API key as read from a file or standard input: without the line's end, and nothing but visible characters.
pub fn key_of(text: &str) -> Result<String, String> {
    let k = text.trim();
    if k.is_empty() || k.len() > MAX_KEY || k.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "API キーは、空白と制御文字を含まない 1〜{MAX_KEY} バイトの 1 行にしてください。"
        ));
    }
    Ok(k.to_string())
}

/// A URL its sessions may send the key to: https, or http to this machine, a private address or a Tailscale address
/// (where nothing on the way reads it). Without a user name or password, which would be logged and shown with it.
pub fn url_of(url: &str) -> Result<String, String> {
    let url = url.trim();
    let bad = || "URL が正しくありません。".to_string();
    if url.len() > MAX_URL || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad());
    }
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("URL は https:// か http:// で始めてください。".into());
    };
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    if authority.contains('@') {
        return Err("ユーザー名やパスワードを含む URL は使えません。".into());
    }
    let host = host_of(authority).ok_or_else(bad)?;
    if !https && !is_near(&host) {
        return Err(
            "http の URL は、このマシン・プライベートアドレス・Tailscale のアドレスだけに使えます。ほかは https にしてください。"
                .into(),
        );
    }
    Ok(url.to_string())
}

/// The host of `host[:port]` (an IPv6 address in brackets), in lowercase.
fn host_of(authority: &str) -> Option<String> {
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        let end = r.find(']')?;
        (&r[..end], r[end + 1..].strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if port.is_some_and(|p| p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let ok = !host.is_empty()
        && (host.parse::<IpAddr>().is_ok()
            || host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.'));
    ok.then_some(host)
}

/// This machine, a private address, or one of Tailscale's (its addresses, and the names of its MagicDNS).
fn is_near(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".ts.net") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => near_v4(a),
        Ok(IpAddr::V6(a)) => match a.to_ipv4_mapped() {
            Some(v4) => near_v4(v4),
            // Loopback, unique local (fc00::/7, Tailscale's fd7a:115c:a1e0::/48 among them).
            None => a == Ipv6Addr::LOCALHOST || (a.segments()[0] & 0xfe00) == 0xfc00,
        },
        Err(_) => false,
    }
}

fn near_v4(a: Ipv4Addr) -> bool {
    // Tailscale's addresses are in 100.64.0.0/10.
    let tailscale = a.octets()[0] == 100 && (a.octets()[1] & 0xc0) == 64;
    a.is_loopback() || a.is_private() || tailscale
}

/// Writes the key of an API connection into a file only its owner can read, replacing what was there.
pub fn write_key(file: &Path, key: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if let Some(dir) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    crate::runlog::hide(key);
    crate::terminal::write_private(file, &format!("{key}\n"))?;
    // One left there keeps its mode when opened.
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
}

/// The key kept in `file`; from then on, no line of the log has it.
pub fn read_key(file: &Path) -> Option<String> {
    let key = key_of(&std::fs::read_to_string(file).ok()?).ok()?;
    crate::runlog::hide(&key);
    Some(key)
}
