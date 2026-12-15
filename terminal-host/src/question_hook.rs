// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The PermissionRequest hook of the sessions gasho-daemon starts, for Claude's questions, in Rust: what
// question-hook.ts in 4rtofl/Gasho.Legacy's apps/daemon/src does (`gasho-terminal-host question-hook <url>`, with the
// question as JSON on stdin). It passes that to gasho-daemon's hook server at `url`, waits until the question is
// answered in Gasho (up to the hook's timeout, an hour), and prints the reply. It prints nothing when gasho-daemon is
// away or gives no decision: Claude Code's own dialog then stays. A command, not an HTTP hook: on a machine with Claude
// Code's sandbox on, HTTP hooks to 127.0.0.1 were answered 403 and never reached gasho-daemon (2.1.332).
use std::env;
use std::io::{self, Read, Write};

use crate::statusline_relay::send_request;

pub fn run(url: String) {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let secret = env::var("GASHO_STATUSLINE_SECRET").ok().filter(|s| !s.is_empty());
    let body = String::from_utf8_lossy(&input);
    if let Some(reply) = ask(&url, &body, secret.as_deref()) {
        let mut out = io::stdout();
        let _ = out.write_all(&reply);
        let _ = out.flush();
    }
}

/// The body of the hook server's answer when it is a 200, else None. No time limit: Claude Code ends the hook at its
/// timeout.
fn ask(url: &str, body: &str, secret: Option<&str>) -> Option<Vec<u8>> {
    let mut stream = send_request(url, body, secret, None).ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).ok()?;
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&answer[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?;
    if status != "200" {
        return None;
    }
    let body = &answer[end + 4..];
    let length = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())
            .flatten()
    });
    Some(match length {
        Some(n) => body[..n.min(body.len())].to_vec(),
        None => body.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    /// A hook server that reads one request and answers with `answer`; returns its URL and what it was sent.
    fn server(answer: &'static str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/hooks", listener.local_addr().unwrap().port());
        let t = thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = c.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                if let Some(at) = text.find("\r\n\r\n") {
                    let len: usize = text
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if got.len() >= at + 4 + len {
                        break;
                    }
                }
            }
            c.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });
        (url, t)
    }

    #[test]
    fn the_question_goes_to_gasho_daemon_with_the_secret_and_its_answer_comes_back() {
        let body = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#;
        let answer: &'static str = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_boxed_str(),
        );
        let (url, t) = server(answer);
        let reply = ask(&url, r#"{"tool_name":"AskUserQuestion"}"#, Some("s3cret")).unwrap();
        assert_eq!(String::from_utf8(reply).unwrap(), body);
        let sent = t.join().unwrap();
        assert!(sent.starts_with("POST /hooks HTTP/1.1\r\n"));
        assert!(sent.contains("X-Gasho-Secret: s3cret\r\n"));
        assert!(sent.ends_with(r#"{"tool_name":"AskUserQuestion"}"#));
    }

    #[test]
    fn no_decision_and_a_refusal_print_nothing_and_gasho_daemon_away_too() {
        let (url, t) = server("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 0\r\n\r\n");
        assert_eq!(ask(&url, "{}", None), Some(Vec::new()));
        t.join().unwrap();
        let (url, t) = server("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n");
        assert_eq!(ask(&url, "{}", None), None);
        t.join().unwrap();
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/hooks", free.local_addr().unwrap().port());
        drop(free);
        assert_eq!(ask(&url, "{}", None), None);
    }
}
