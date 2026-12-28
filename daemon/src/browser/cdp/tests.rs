// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;
use tokio::io::AsyncReadExt;

async fn read_one(io: &mut (impl AsyncRead + Unpin)) -> Value {
    let mut buf = Vec::new();
    loop {
        match io.read_u8().await.unwrap() {
            0 => return serde_json::from_slice(&buf).unwrap(),
            b => buf.push(b),
        }
    }
}

#[tokio::test]
async fn answers_reach_who_asked_whatever_their_order_and_events_come_apart() {
    let (ours, theirs) = tokio::io::duplex(1024);
    let (read, write) = tokio::io::split(ours);
    let (cdp, mut events) = Cdp::over(read, write);
    let (mut their_read, mut their_write) = tokio::io::split(theirs);
    let chromium = async {
        let a = read_one(&mut their_read).await;
        let b = read_one(&mut their_read).await;
        assert_eq!(
            (a["method"].as_str(), a["sessionId"].as_str()),
            (Some("A.a"), Some("s"))
        );
        assert_eq!(b.get("sessionId"), None);
        let all = format!(
            "{}\0{}\0{}\0",
            json!({ "id": b["id"], "error": { "message": "no" } }),
            json!({ "method": "Page.x", "sessionId": "s", "params": { "n": 1 } }),
            json!({ "id": a["id"], "result": { "ok": true } }),
        );
        // Cut in the middle of a message.
        let (head, tail) = all.as_bytes().split_at(30);
        their_write.write_all(head).await.unwrap();
        tokio::task::yield_now().await;
        their_write.write_all(tail).await.unwrap();
    };
    let asked = async {
        tokio::join!(
            cdp.call(Some("s"), "A.a", json!({})),
            cdp.call(None, "B.b", json!({ "text": "ひみつ" }))
        )
    };
    let ((a, b), ()) = tokio::join!(asked, chromium);
    assert_eq!(a, Ok(json!({ "ok": true })));
    assert_eq!(b, Err("B.b: no".into()));
    let e = events.recv().await.unwrap();
    assert_eq!((e.method.as_str(), e.session.as_deref()), ("Page.x", Some("s")));
    assert_eq!(e.params["n"], 1);
}

#[tokio::test]
async fn who_waits_is_told_when_chromium_ends() {
    let (ours, theirs) = tokio::io::duplex(1024);
    let (read, write) = tokio::io::split(ours);
    let (cdp, mut events) = Cdp::over(read, write);
    let (r, ()) = tokio::join!(cdp.call(None, "A.a", json!({})), async { drop(theirs) });
    assert_eq!(r, Err(ENDED.into()));
    assert!(events.recv().await.is_none());
    assert_eq!(cdp.call(None, "A.a", json!({})).await, Err(ENDED.into()));
}
