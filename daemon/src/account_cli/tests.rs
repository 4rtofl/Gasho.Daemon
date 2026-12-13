// `gasho-daemon account` against a made-up daemon that answers each request with `answer`.
use std::cell::RefCell;

use super::*;
use crate::control::boxed;

const KEY: &str = "sk-gasho-test-not-a-real-key";
const URL: &str = "https://api.example.com";

struct Daemon {
    answer: Value,
    asked: RefCell<Vec<Value>>,
    out: RefCell<Vec<String>>,
    notes: RefCell<Vec<String>>,
}

fn daemon(answer: Value) -> Daemon {
    Daemon {
        answer,
        asked: RefCell::new(Vec::new()),
        out: RefCell::new(Vec::new()),
        notes: RefCell::new(Vec::new()),
    }
}

fn io(d: &Daemon) -> AccountCliIo<'_> {
    AccountCliIo {
        request: Box::new(move |req| {
            d.asked.borrow_mut().push(req);
            let answer = d.answer.clone();
            boxed(async move { Ok(answer) })
        }),
        read_file: Box::new(|f| match f {
            "/keys/k" => Ok(format!("{KEY}\n")),
            _ => Err(format!("{f}: No such file or directory")),
        }),
        read_stdin: Box::new(|_| Ok(format!("{KEY}\n"))),
        out: Box::new(move |s| d.out.borrow_mut().push(s.to_string())),
        note: Box::new(move |s| d.notes.borrow_mut().push(s.to_string())),
    }
}

fn args(s: &str) -> Vec<String> {
    s.split(' ').map(String::from).collect()
}

#[tokio::test]
async fn add_api_sends_the_key_read_from_a_file_or_standard_input_and_prints_the_account_without_it() {
    let account = json!({ "id": "a1", "api": { "name": "Local", "model": "qwen" }, "active": false });
    let d = daemon(json!({ "ok": true, "id": "a1", "active": false, "account": account }));
    let a = args(&format!(
        "add-api --name Local --url {URL} --model qwen --context-tokens 32768 --key-file /keys/k"
    ));
    account_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        d.asked.borrow()[0],
        json!({ "op": "account.add-api", "name": "Local", "url": URL, "model": "qwen", "key": format!("{KEY}\n"),
            "contextTokens": 32768 })
    );
    assert_eq!(serde_json::from_str::<Value>(&d.out.borrow()[0]).unwrap(), account);
    // Not used until the Beta features are enabled: said on stderr.
    assert!(d.notes.borrow()[0].contains("api-accounts"));

    let d = daemon(json!({ "ok": true, "id": "a1", "active": true, "account": account }));
    account_command(
        &args("add-api --name=Local --url=http://localhost:8080 --model=qwen --key-stdin"),
        &io(&d),
    )
    .await
    .unwrap();
    assert_eq!(d.asked.borrow()[0]["key"], format!("{KEY}\n"));
    assert!(d.notes.borrow().is_empty());
}

#[tokio::test]
async fn add_api_never_takes_the_key_as_an_argument_and_needs_exactly_one_way_to_read_it() {
    for a in [
        format!("add-api --name L --url {URL} --model m --key {KEY}"),
        format!("add-api --name L --url {URL} --model m --key={KEY}"),
        format!("add-api --name L --url {URL} --model m"),
        format!("add-api --name L --url {URL} --model m --key-file /keys/k --key-stdin"),
        format!("add-api --name L --url {URL} --model m --key-file /keys/none"),
        format!("add-api --url {URL} --model m --key-stdin"),
        format!("add-api --name L --url {URL} --model m --context-tokens many --key-stdin"),
    ] {
        let d = daemon(json!({ "ok": true }));
        let e = account_command(&args(&a), &io(&d)).await.unwrap_err();
        assert!(d.asked.borrow().is_empty(), "{a}");
        assert!(!e.contains(KEY), "{e}");
    }
}

#[tokio::test]
async fn list_prints_the_accounts_and_says_when_the_api_connections_are_not_used() {
    let accounts = json!([
        { "id": "home", "default": true, "status": "available" },
        { "id": "a1", "default": false, "status": "available", "api": { "name": "Local", "model": "qwen" },
            "active": false }
    ]);
    let d = daemon(json!({ "ok": true, "accounts": accounts }));
    account_command(&args("list"), &io(&d)).await.unwrap();
    assert_eq!(d.asked.borrow()[0], json!({ "op": "account.list" }));
    assert_eq!(serde_json::from_str::<Value>(&d.out.borrow()[0]).unwrap(), accounts);
    assert!(d.notes.borrow()[0].contains("session-accounts"));
}

#[tokio::test]
async fn remove_names_the_api_connection_and_passes_on_why_the_daemon_refused() {
    let d = daemon(json!({ "ok": true, "id": "a1" }));
    account_command(&args("remove a1"), &io(&d)).await.unwrap();
    assert_eq!(d.asked.borrow()[0], json!({ "op": "account.remove", "id": "a1" }));

    let d = daemon(json!({ "ok": false, "error": "この API 接続を使っているセッションがあります" }));
    let e = account_command(&args("remove a1"), &io(&d)).await.unwrap_err();
    assert!(e.contains("セッション"), "{e}");

    let d = daemon(json!({ "ok": true }));
    assert!(account_command(&args("remove"), &io(&d)).await.is_err());
    assert!(account_command(&args("remove a1 --force"), &io(&d)).await.is_err());
    assert!(d.asked.borrow().is_empty());
}
