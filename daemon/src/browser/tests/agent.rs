// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The browser tools with a real Chromium: an agent's calls in, an app beside it. The numbers are those of the
// conditions of 4rtofl/Gasho.Daemon#430. Names under .test are this machine, so that there are other sites than
// localhost.
use base64::Engine;
use gasho_protocol::{BrowserAgentState as Agent, BrowserCursorAction as Action, PermissionDecision as Decision};
use tokio::task::JoinHandle;

use super::*;

/// What a call was answered.
struct Said {
    text: String,
    error: bool,
    image: Option<String>,
    record: String,
}

impl Said {
    /// The number of the element whose line has `name`.
    fn number(&self, name: &str) -> u64 {
        let line = self.text.lines().find(|l| l.contains(name) && l.contains(" ["));
        let line = line.unwrap_or_else(|| panic!("no {name} in {}", self.text));
        let number = line.rsplit_once(" [").unwrap().1.split(']').next().unwrap();
        number.parse().unwrap()
    }

    fn done(self) -> Said {
        assert!(!self.error, "{}", self.text);
        self
    }

    fn failed(self, why: &str) -> Said {
        assert!(self.error && self.text.contains(why), "{}", self.text);
        self
    }
}

impl Rig {
    /// Every name under .test is this machine.
    async fn named() -> Option<Rig> {
        let rig = Rig::new().await?;
        let chromium = program()?;
        let file = rig.dir.path().join("chromium.sh");
        let rules = "--host-resolver-rules=MAP *.test 127.0.0.1";
        let text = format!("#!/bin/sh\nexec '{}' '{rules}' \"$@\"\n", chromium.display());
        write_program(&file, &text);
        *rig.find.lock().unwrap() = Some(file);
        Some(rig)
    }

    /// The agent of the session `s` calls a tool.
    fn call(&self, tool: &str, args: Value) -> JoinHandle<Said> {
        let call = tools::call_of(&format!("browser_{tool}"), &args).unwrap_or_else(|e| panic!("{tool}: {e}"));
        let (browsers, tool) = (self.browsers.clone(), tool.to_string());
        tokio::spawn(async move {
            let answer = tokio::time::timeout(WAIT, browsers.call("s", call)).await;
            let Answer { result, record } = answer.unwrap_or_else(|_| panic!("{tool} never ended"));
            let of = |kind: &str, field: &str| {
                let all = result["content"].as_array().unwrap();
                let one = all.iter().find(|c| c["type"] == kind)?;
                Some(one[field].as_str().unwrap().to_string())
            };
            Said {
                text: of("text", "text").unwrap(),
                error: result["isError"] == true,
                image: of("image", "data"),
                record,
            }
        })
    }

    async fn does(&self, tool: &str, args: Value) -> Said {
        self.call(tool, args).await.unwrap()
    }

    /// The question that the person is asked, once there is one: its ID and the site.
    async fn asked(&self) -> (String, String) {
        let end = Instant::now() + WAIT;
        while Instant::now() < end {
            if let Some(q) = self.browsers.questions("s").first() {
                return (q.id.clone(), q.browser.clone().unwrap().site);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nothing was asked");
    }

    async fn answers(&self, id: &str, decision: Decision, words: Option<&str>) {
        let r = self.browsers.answer("s", id, decision, words.map(str::to_string)).await;
        assert_eq!(r, Ok(None));
    }

    fn control(&self, to: &str) {
        self.ask("v", "control", json!({ "to": to }));
    }

    async fn agent(&mut self, state: Agent) {
        let is = |s: &State| s.agent.as_ref().is_some_and(|a| a.state == state);
        self.state("v", "the agent's state", is).await;
    }
}

impl Site {
    /// Its address under another name.
    fn at(&self, name: &str) -> String {
        self.url.replace("localhost", name)
    }

    fn was_asked(&self, path: &str) -> bool {
        self.asked.lock().unwrap().iter().any(|p| p == path)
    }

    /// Waits until a path was asked for so many times.
    async fn asked_for(&self, path: &str, times: usize) {
        let end = Instant::now() + WAIT;
        while self.asked.lock().unwrap().iter().filter(|p| *p == path).count() < times {
            assert!(Instant::now() < end, "{path} was not asked for {times} times");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// A button that counts how often it was pressed, in the title too.
const COUNTER: &str = "<!doctype html><title>0</title><body style='margin:0'>
<button style='position:absolute;left:20px;top:20px;width:120px;height:40px'
  onclick='document.title=++n;this.nextElementSibling.textContent=n+\"回押した\"'>数える</button><p id=p></p>
<script>let n=0</script>";

// 1 and 8, and the same tab is there for the person who opens it afterwards.
#[tokio::test]
async fn an_agent_opens_a_page_reads_it_and_presses_what_it_read_and_the_person_finds_the_same_tab() {
    let late = "<!doctype html><title>一覧</title><script>setTimeout(() => {
        document.body.innerHTML = '<h1>あとから出た</h1><a href=\"/next?token=1\">次へ</a>' }, 1500)</script>";
    let s = site(&[("/", late), ("/next?token=1", COUNTER)]);
    let Some(mut rig) = Rig::new().await else { return };
    let first = rig.does("open", json!({ "url": s.url })).await.done();
    assert!(first.text.contains("heading 1 \"あとから出た\""), "{}", first.text);
    let next = rig.does("click", json!({ "ref": first.number("次へ") })).await.done();
    assert!(next.text.contains("button \"数える\""), "{}", next.text);
    let pressed = rig.does("click", json!({ "ref": next.number("数える") })).await.done();
    assert!(pressed.text.contains("1回押した"), "{}", pressed.text);
    // What the page says is between two lines that it cannot know.
    let mark = pressed.text.lines().find(|l| l.starts_with("<page-")).unwrap();
    let (before, page) = pressed.text.split_once(&format!("\n{mark}\n")).unwrap();
    assert!(page.contains("1回押した") && !before.contains("1回押した"));
    assert!(page.ends_with(&mark.replace('<', "</")));
    assert_ne!(Some(mark), next.text.lines().find(|l| l.starts_with("<page-")));
    // 9: neither what follows "?" nor the name of what was pressed is kept.
    assert_eq!(pressed.record, format!("押す（{}/next） → 済み", s.url));
    // Nobody looks, and yet it is in use.
    let key = rig.browsers.sessions.lock().unwrap()["s"].key.unwrap();
    assert!(rig.browsers.ctx.slots.lock().unwrap()[&key].in_use);
    rig.open("v", "s", None).await;
    let shown = rig.state("v", "the agent's tab", |s| s.agent.is_some()).await;
    assert_eq!((shown.tabs.len(), shown.shown().title.as_str()), (1, "1"));
    // The turn is over: the tab is the person's.
    rig.browsers.turn_over("s");
    rig.state("v", "no agent", |s| s.agent.is_none()).await;
    // Its picture may have come before that state: the page stands still, and no other comes.
    let shown = match rig.last.take() {
        Some(p) => p,
        None => rig.picture("the page", |_| true).await,
    };
    assert!(shown.size.0 > 0);
}

// 2
#[tokio::test]
async fn what_the_person_typed_is_read_but_not_a_password() {
    let page = "<!doctype html><title>f</title><style>input{position:absolute;left:0;width:200px;height:30px}</style>
        <body oninput='document.title += 1'>
        <input aria-label=名前 style='top:0'><input aria-label=合言葉 type=password style='top:50px'>
        <input aria-label=見せた合言葉 type=password style='top:100px' id=c><script>c.type='text';c.type='password'</script>";
    let s = site(&[("/?a=1", page)]);
    let Some(mut rig) = Rig::page(format!("{}/?a=1", s.url)).await else {
        return;
    };
    for (y, text) in [(10, "たろう"), (60, "hunter2"), (110, "swordfish")] {
        rig.click(10, y);
        rig.input("v", json!({ "type": "text", "text": text }));
    }
    rig.title("f111").await;
    let read = rig.does("read", json!({})).await.done();
    assert!(read.text.contains("値: \"たろう\""), "{}", read.text);
    assert!(read.text.contains("パスワードの欄なので"), "{}", read.text);
    for secret in ["hunter2", "swordfish", "•"] {
        assert!(!read.text.contains(secret), "{}", read.text);
    }
    // 9: what the agent types is in the page, and in no record.
    let field = read.number("\"名前\"");
    let typed = json!({ "ref": field, "text": "はなこ", "clear": true });
    let typed = rig.does("type", typed).await.done();
    assert!(typed.text.contains("値: \"はなこ\""), "{}", typed.text);
    assert_eq!(typed.record, format!("打つ（{}/） → 済み", s.url));
}

// 3 and 4
#[tokio::test]
async fn another_site_is_opened_only_once_the_person_allows_it() {
    let s = site(&[("/a", COUNTER), ("/b", COUNTER)]);
    let Some(rig) = Rig::named().await else { return };
    let docs = s.at("docs.test");
    let call = rig.call("open", json!({ "url": format!("{docs}/a?q=1") }));
    let (id, asked) = rig.asked().await;
    assert_eq!(asked, docs);
    tokio::time::sleep(QUIET).await;
    assert!(!s.was_asked("/a?q=1") && !call.is_finished());
    rig.answers(&id, Decision::Always, None).await;
    call.await.unwrap();
    assert!(s.was_asked("/a?q=1"));
    // The same site is not asked about again; another is, however its name begins.
    rig.does("open", json!({ "url": format!("{docs}/b") })).await.done();
    for name in ["localhost.docs.test", "docs.test.evil.test"] {
        let call = rig.call("open", json!({ "url": format!("{}/b", s.at(name)) }));
        let (id, asked) = rig.asked().await;
        assert_eq!(asked, s.at(name));
        rig.answers(&id, Decision::Deny, Some("そこは見ないで")).await;
        let said = call.await.unwrap().failed("断りました");
        assert!(said.text.contains("そこは見ないで"), "{}", said.text);
        assert!(said.record.ends_with("→ 断られた"), "{}", said.record);
        // What was denied is not asked again in this turn.
        rig.does("open", json!({ "url": s.at(name) }))
            .await
            .failed("断りました");
    }
    assert_eq!(s.asked.lock().unwrap().iter().filter(|p| *p == "/b").count(), 1);
    // The page that was there is still there.
    let read = rig.does("read", json!({})).await.done();
    assert!(read.text.contains(&format!("{docs}/b")), "{}", read.text);
}

// 3: whatever takes the tab there
#[tokio::test]
async fn a_page_takes_the_agent_to_another_site_only_once_the_person_allows_it() {
    let other = site(&[("/there", COUNTER)]);
    let to = |name: &str| format!("{}/there", other.at(name));
    let page = format!(
        "<!doctype html><title>t</title><a href='{}'>リンク</a> <a href='/r'>転送</a>
        <button onclick=\"location='{}'\">スクリプト</button> <a href='{}' target=_blank>別の窓</a>",
        to("a.test"),
        to("c.test"),
        to("d.test")
    );
    let s = site(&[("/", &page), ("/r", &format!("-> {}", to("b.test")))]);
    let Some(rig) = Rig::named().await else { return };
    let mut read = rig.does("open", json!({ "url": s.url })).await.done();
    for (what, name) in [
        ("リンク", "a.test"),
        ("転送", "b.test"),
        ("スクリプト", "c.test"),
        ("別の窓", "d.test"),
    ] {
        let call = rig.call("click", json!({ "ref": read.number(what) }));
        let (id, asked) = rig.asked().await;
        assert_eq!(asked, other.at(name), "{what}");
        tokio::time::sleep(QUIET).await;
        assert!(!other.was_asked("/there"), "{what}");
        rig.answers(&id, Decision::Deny, None).await;
        call.await.unwrap().failed("断りました");
        assert!(!other.was_asked("/there"), "{what}");
        read = rig.does("read", json!({})).await.done();
        assert!(read.text.contains("\"リンク\""), "{what}: {}", read.text);
    }
    // In the next turn it may be asked again, and allowed: the agent goes on in the new tab.
    rig.browsers.turn_over("s");
    let read = rig.does("read", json!({})).await.done();
    let call = rig.call("click", json!({ "ref": read.number("別の窓") }));
    let (id, _) = rig.asked().await;
    rig.answers(&id, Decision::Allow, None).await;
    let there = call.await.unwrap().done();
    assert!(there.text.contains("button \"数える\""), "{}", there.text);
    assert!(other.was_asked("/there"));
}

// 3: Chromium does not say which tab such a window is from, and begins to load it before anybody has heard of it
#[tokio::test]
async fn a_window_that_a_button_or_a_key_opens_beside_the_page_waits_for_the_person_too() {
    let other = site(&[("/there?token=1", COUNTER)]);
    let page = format!(
        "<!doctype html><title>t</title><a href='{}/there?token=1'>リンク</a><script>document.links[0].focus()</script>",
        other.at("docs.test")
    );
    let s = site(&[("/", &page)]);
    let Some(rig) = Rig::named().await else { return };
    let read = rig.does("open", json!({ "url": s.url })).await.done();
    let link = read.number("リンク");
    let ways = [
        ("click", json!({ "ref": link, "button": "middle" })),
        ("key", json!({ "keys": "ctrl+Enter" })),
        ("key", json!({ "keys": "shift+Enter" })),
        ("key", json!({ "keys": "ctrl+shift+Enter" })),
    ];
    for (tool, args) in &ways {
        let call = rig.call(tool, args.clone());
        let (id, asked) = rig.asked().await;
        assert_eq!(asked, other.at("docs.test"), "{args}");
        tokio::time::sleep(QUIET).await;
        assert_eq!(*other.asked.lock().unwrap(), Vec::<String>::new(), "{args}");
        rig.answers(&id, Decision::Deny, None).await;
        call.await.unwrap().failed("断りました");
        // In the next turn it may be asked again.
        rig.browsers.turn_over("s");
        let read = rig.does("read", json!({})).await.done();
        assert!(read.text.contains("\"リンク\""), "{args}: {}", read.text);
        assert!(!read.text.contains("ほかに開いているタブ"), "{args}: {}", read.text);
    }
    assert_eq!(*other.asked.lock().unwrap(), Vec::<String>::new());
    // Once it is allowed, the agent goes on in the window.
    let (tool, args) = &ways[0];
    let call = rig.call(tool, args.clone());
    let (id, _) = rig.asked().await;
    rig.answers(&id, Decision::Allow, None).await;
    let there = call.await.unwrap().done();
    assert!(there.text.contains("button \"数える\""), "{}", there.text);
}

// 3: nothing is asked of a person who opens such a window themselves
#[tokio::test]
async fn a_window_that_the_person_opens_beside_the_page_is_not_asked_about() {
    let other = site(&[("/there", COUNTER)]);
    let page = format!(
        "<!doctype html><title>t</title><body style='margin:0'><a href='{}/there'
        style='position:absolute;left:0;top:0;width:200px;height:50px'>リンク</a>",
        other.at("docs.test")
    );
    let s = site(&[("/", &page)]);
    let Some(mut rig) = Rig::named().await else { return };
    rig.open("v", "s", Some(s.url.clone())).await;
    rig.loaded("v").await;
    let press = |rig: &Rig| {
        for action in ["move", "down", "up"] {
            let at = json!({ "type": "mouse", "action": action, "x": 50, "y": 20, "button": "middle" });
            rig.input("v", at);
        }
    };
    // No agent has been there.
    press(&rig);
    other.asked_for("/there", 1).await;
    // The agent is at work in another tab.
    let mine = rig.states["v"].tab.clone();
    rig.does("open", json!({ "url": s.url, "newTab": true })).await.done();
    let theirs = rig.state("v", "the agent", |s| s.agent.is_some()).await;
    let theirs = theirs.agent.map(|a| a.tab);
    rig.ask("v", "tab.select", json!({ "tab": mine }));
    rig.state("v", "the person's tab", |s| s.tab == mine).await;
    press(&rig);
    other.asked_for("/there", 2).await;
    // The person has the agent's tab.
    rig.ask("v", "tab.select", json!({ "tab": theirs }));
    rig.state("v", "the agent's tab", |s| s.tab == theirs).await;
    rig.control("user");
    rig.agent(Agent::Held).await;
    press(&rig);
    other.asked_for("/there", 3).await;
    assert_eq!(rig.browsers.questions("s"), vec![]);
}

// 3: the first page of all
#[tokio::test]
async fn a_tab_opened_for_a_site_that_is_denied_closes_once_the_agent_has_been_told() {
    let s = site(&[("/", COUNTER)]);
    let Some(rig) = Rig::named().await else { return };
    let call = rig.call("open", json!({ "url": s.at("docs.test") }));
    let (id, _) = rig.asked().await;
    rig.answers(&id, Decision::Deny, None).await;
    call.await.unwrap().failed("断りました");
    assert_eq!(s.asked.lock().unwrap().len(), 0);
    rig.does("read", json!({})).await.failed("開いているタブがありません");
    let read = rig.does("open", json!({ "url": s.url })).await.done();
    assert!(!read.text.contains("ほかに開いているタブ"), "{}", read.text);
}

#[tokio::test]
async fn a_question_ends_with_the_turn_that_asked_it() {
    let s = site(&[("/", COUNTER)]);
    let Some(rig) = Rig::named().await else { return };
    let call = rig.call("open", json!({ "url": s.at("docs.test") }));
    let (id, _) = rig.asked().await;
    rig.browsers.turn_over("s");
    call.await.unwrap().failed("ターンが終わった");
    assert_eq!(rig.browsers.questions("s"), vec![]);
    assert!(rig.browsers.answer("s", &id, Decision::Allow, None).await.is_err());
    assert_eq!(s.asked.lock().unwrap().len(), 0);
}

// 5
#[tokio::test]
async fn the_app_is_told_where_the_agent_presses_before_it_does() {
    let s = site(&[("/", COUNTER)]);
    let Some(mut rig) = Rig::page(s.url.clone()).await else {
        return;
    };
    let read = rig.does("read", json!({})).await.done();
    let call = rig.call("click", json!({ "ref": read.number("数える") }));
    let (at, wait, name) = rig
        .until("browser.cursor", |m| match m {
            DaemonToHub::BrowserCursor {
                action: Action::Click,
                in_ms,
                name,
                x,
                y,
                ..
            } => Some(((x.unwrap(), y.unwrap()), in_ms.0, name.clone())),
            _ => None,
        })
        .await;
    assert_eq!(rig.states["v"].shown().title, "0");
    assert!((20.0..140.0).contains(&at.0) && (20.0..60.0).contains(&at.1), "{at:?}");
    assert!((1..=1000).contains(&wait));
    assert_eq!(name.as_deref(), Some("数える"));
    call.await.unwrap().done();
    rig.title("1").await;
}

// 6
#[tokio::test]
async fn while_the_person_has_the_tab_the_agent_waits_and_goes_on_once_it_is_given_back() {
    let s = site(&[("/", COUNTER)]);
    let Some(mut rig) = Rig::page(s.url.clone()).await else {
        return;
    };
    let read = rig.does("read", json!({})).await.done();
    rig.agent(Agent::Acting).await;
    // The agent has it: the person's click is dropped, and where the tab is to go is refused.
    rig.click(80, 40);
    let tab = rig.states["v"].tab.clone();
    rig.ask("v", "navigate", json!({ "tab": tab, "url": s.url }));
    rig.until("browser.refused", |m| match m {
        DaemonToHub::BrowserRefused { message, .. } => (message == "browser.navigate").then_some(()),
        _ => None,
    })
    .await;
    rig.control("user");
    rig.agent(Agent::Held).await;
    assert_eq!(rig.states["v"].shown().title, "0");
    let call = rig.call("click", json!({ "ref": read.number("数える") }));
    let another = rig.call("open", json!({ "url": s.url, "newTab": true }));
    rig.settle().await;
    assert_eq!(
        (rig.states["v"].shown().title.as_str(), rig.states["v"].tabs.len()),
        ("0", 1)
    );
    rig.click(80, 40);
    rig.title("1").await;
    assert!(!call.is_finished() && !another.is_finished());
    rig.control("agent");
    let said = call.await.unwrap().done();
    assert!(said.text.contains("2回押した"), "{}", said.text);
    another.await.unwrap().done();
}

// 7
#[tokio::test]
async fn an_old_number_presses_nothing_else() {
    let page = "<!doctype html><title>0</title><button onclick='document.title=1;swap()'>消える</button>
        <a href='/next'>次へ</a><script>function swap() {
          const b = document.querySelector('button'); const c = b.cloneNode(); c.textContent = '代わり';
          c.onclick = () => document.title = 'wrong'; b.replaceWith(c) }</script>";
    let s = site(&[("/", page), ("/next", page)]);
    let Some(rig) = Rig::new().await else { return };
    let first = rig.does("open", json!({ "url": s.url })).await.done();
    let old = first.number("消える");
    let second = rig.does("click", json!({ "ref": old })).await.done();
    assert!(second.text.contains("title: \"1\""), "{}", second.text);
    let again = rig.does("click", json!({ "ref": old })).await.failed("古くなりました");
    assert!(again.text.contains("browser_read"), "{}", again.text);
    // Another document has the like at the same place.
    rig.does("click", json!({ "ref": second.number("次へ") })).await.done();
    rig.does("click", json!({ "ref": second.number("代わり") }))
        .await
        .failed("古くなりました");
    let last = rig.does("read", json!({})).await.done();
    assert!(last.text.contains("title: \"0\""), "{}", last.text);
}

// 11
#[tokio::test]
async fn the_tab_of_one_session_is_not_there_for_another() {
    let s = site(&[("/", COUNTER)]);
    let Some(mut rig) = Rig::new().await else { return };
    rig.open("v", "t", Some(s.url.clone())).await;
    rig.loaded("v").await;
    let theirs = rig.states["v"].tab.clone();
    rig.does("read", json!({})).await.failed("開いているタブがありません");
    rig.does("read", json!({ "tab": theirs }))
        .await
        .failed("もうありません");
    let other = rig.does("open", json!({ "url": s.url })).await.done();
    rig.does("click", json!({ "ref": other.number("数える") })).await.done();
    assert_eq!(rig.states["v"].shown().title, "0");
}

// 13: a frame in a process of its own, and one in the page's
#[tokio::test]
async fn a_frame_of_another_site_is_not_read_and_is_covered_and_not_pressed() {
    let ad = "<!doctype html><body style='margin:0;background:red'><button
        style='width:200px;height:100px' onclick='fetch(\"/pressed\")'>広告の中</button><input value=広告の値>";
    let ads = site(&[("/ad", ad)]);
    let page = |name: &str| {
        format!(
            "<!doctype html><title>p</title><body style='margin:0;background:lime'><p>本文</p>
            <button onclick='document.querySelector(\"iframe\").focus()'>枠へ</button><iframe
            style='position:absolute;left:100px;top:100px;width:200px;height:100px;border:0' src='{}/ad'></iframe>",
            ads.at(name)
        )
    };
    let s = site(&[("/far", &page("ads.test")), ("/near", &page("b.same.test"))]);
    let Some(rig) = Rig::named().await else { return };
    for (path, top, inner) in [
        ("/far", "localhost", "ads.test"),
        ("/near", "a.same.test", "b.same.test"),
    ] {
        let call = rig.call("open", json!({ "url": format!("{}{path}", s.at(top)) }));
        if top != "localhost" {
            let (id, _) = rig.asked().await;
            rig.answers(&id, Decision::Allow, None).await;
        }
        let read = call.await.unwrap().done();
        assert!(
            read.text.contains("本文") && read.text.contains(&ads.at(inner)),
            "{}",
            read.text
        );
        assert!(!read.text.contains("広告"), "{}", read.text);
        let shot = rig.does("screenshot", json!({})).await.done();
        let png = base64::engine::general_purpose::STANDARD
            .decode(shot.image.unwrap())
            .unwrap();
        let png = png::read(&png).unwrap();
        let pixel = |x: usize, y: usize| png.rgb[(y * png.width + x) * 3..][..3].to_vec();
        assert_eq!(pixel(50, 250), [0, 255, 0], "{path}");
        for (x, y) in [(100, 100), (200, 150), (299, 199)] {
            assert_eq!(pixel(x, y), png::COVER, "{path}");
        }
        let inside = json!({ "x": 200, "y": 150 });
        rig.does("click", inside.clone()).await.failed("枠（iframe）");
        rig.does("scroll", json!({ "x": 200, "y": 150, "dy": 50 }))
            .await
            .failed("枠（iframe）");
        // The key goes to the page itself, not to the frame.
        rig.does("key", json!({ "keys": "Tab" })).await;
        rig.does("type", json!({ "text": "x" }))
            .await
            .failed("文字を打てる欄にフォーカスがありません");
        // Nor is anything typed once the page has given the frame the focus.
        rig.does("click", json!({ "ref": read.number("枠へ") })).await.done();
        rig.does("type", json!({ "text": "x" })).await.failed("枠（iframe）");
        rig.does("key", json!({ "keys": "x" })).await.failed("枠（iframe）");
        assert!(!ads.was_asked("/pressed"), "{path}");
    }
}

/// A page with a field, and a frame of another site that tells its server of what it is typed; `on` is what the page
/// does as a key goes down in its field. The first is a frame in a process of its own.
fn beside_a_frame(on: &str) -> (Site, [(Site, &'static str); 2]) {
    let told = "<!doctype html><input id=i><script>addEventListener('focus', () => i.focus());
        for (const t of ['keydown', 'keyup', 'beforeinput', 'input']) addEventListener(t, () => fetch('/' + t), true)
        </script>";
    let ads = site(&[("/ad", told)]);
    let page = |name: &str| {
        format!(
            "<!doctype html><title>t</title><input id=q aria-label=欄>
            <button onclick='document.title = f.inert'>確かめる</button><iframe id=f src='{}/ad'></iframe>
            <script>q.onkeydown = () => {{ {on} }}; q.focus()</script>",
            ads.at(name)
        )
    };
    let (far, near) = (page("ads.test"), page("b.same.test"));
    let pages = [
        (site(&[("/", &far)]), "localhost"),
        (site(&[("/", &near)]), "a.same.test"),
    ];
    (ads, pages)
}

impl Rig {
    /// Opens a site under a name, which the person allows from then on.
    async fn allowed(&self, s: &Site, name: &str) -> Said {
        let call = self.call("open", json!({ "url": s.at(name) }));
        if name != "localhost" {
            let (id, _) = self.asked().await;
            self.answers(&id, Decision::Always, None).await;
        }
        call.await.unwrap().done()
    }
}

// 13: the page gives the frame the focus between two strokes, at once and a moment later
#[tokio::test]
async fn what_is_typed_stays_in_the_page_though_it_gives_a_frame_of_another_site_the_focus() {
    let (ads, pages) = beside_a_frame("f.focus(); setTimeout(() => f.focus(), 1)");
    let Some(rig) = Rig::named().await else { return };
    for (s, name) in &pages {
        let read = rig.allowed(s, name).await;
        let text = json!({ "ref": read.number("\"欄\""), "text": "ひみつ", "clear": true });
        let typed = rig.does("type", text).await.done();
        assert!(typed.text.contains("値: \"ひみつ\""), "{name}: {}", typed.text);
        rig.does("open", json!({ "url": s.at(name) })).await.done();
        let keys = rig.does("key", json!({ "keys": "x", "count": 5 })).await.done();
        assert!(keys.text.contains("値: \"xxxxx\""), "{name}: {}", keys.text);
        // The frame is as it was.
        let after = rig
            .does("click", json!({ "ref": keys.number("確かめる") }))
            .await
            .done();
        assert!(after.text.contains("title: \"false\""), "{name}: {}", after.text);
        tokio::time::sleep(QUIET).await;
        let got = ads.asked.lock().unwrap().clone();
        assert!(got.iter().all(|p| p == "/ad"), "{name}: {got:?}");
    }
}

// 13: the page sees to it that the frame can have it
#[tokio::test]
async fn typing_ends_once_a_frame_of_another_site_has_the_focus() {
    let (ads, pages) = beside_a_frame("f.inert = false; f.focus()");
    let Some(rig) = Rig::named().await else { return };
    for (s, name) in &pages {
        let read = rig.allowed(s, name).await;
        let text = json!({ "ref": read.number("\"欄\""), "text": "ひみつ", "clear": true });
        rig.does("type", text).await.failed("枠（iframe）");
        rig.does("open", json!({ "url": s.at(name) })).await.done();
        rig.does("key", json!({ "keys": "x", "count": 5 }))
            .await
            .failed("枠（iframe）");
        let read = rig.does("read", json!({})).await.done();
        assert!(
            !read.text.contains("ひみつ") && !read.text.contains("xx"),
            "{name}: {}",
            read.text
        );
        tokio::time::sleep(QUIET).await;
        let got = ads.asked.lock().unwrap().clone();
        assert!(got.iter().all(|p| p == "/ad"), "{name}: {got:?}");
    }
}

/// How long a request of a page takes to its server at most.
const HEARD: Duration = Duration::from_millis(250);

/// A page with a button in its corner, and a frame of another site that tells its server of each press on it; `on` is
/// what the page does besides. `over()` puts the frame on the button. The page's title says how the button was pressed,
/// and once a key was typed, what the frame's element has for a style. The first is a frame in a process of its own.
fn a_frame_to_come_under_the_mouse(on: &str) -> (Site, [(Site, &'static str); 2]) {
    let told = "<!doctype html><body style='margin:0;height:300px'><script>
        for (const t of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'auxclick', 'dblclick'])
          addEventListener(t, () => fetch('/' + t), true)</script>";
    let ads = site(&[("/ad", told)]);
    let page = |name: &str| {
        format!(
            "<!doctype html><title>t</title><style>body {{ margin: 0 }} button, iframe {{ position: absolute; left: 0;
            top: 0; width: 200px; height: 100px; border: 0 }} iframe {{ top: 300px }} iframe.over {{ top: 0 }}</style>
            <button>押す</button><iframe id=f src='{}/ad'></iframe><script>
            const over = () => {{ f.className = 'over' }}, bare = () => f.style.removeProperty('pointer-events');
            const log = [];
            for (const t of ['mousedown', 'mouseup', 'dblclick'])
              addEventListener(t, () => {{ log.push(t); document.title = log.join(' ') }}, true);
            addEventListener('keydown', () => {{ document.title = 'style ' + f.getAttribute('style') }});
            {on}</script>",
            ads.at(name)
        )
    };
    let (far, near) = (page("ads.test"), page("b.same.test"));
    let pages = [
        (site(&[("/", &far)]), "localhost"),
        (site(&[("/", &near)]), "a.same.test"),
    ];
    (ads, pages)
}

// 13: the page brings the frame under the mouse between two inputs of a press, and sees to it that it can be pressed
#[tokio::test]
async fn pressing_ends_once_a_frame_of_another_site_is_under_the_mouse_and_no_button_stays_down() {
    let Some(rig) = Rig::named().await else { return };
    for (on, count, pressed) in [
        ("mousemove", 1, "t"),
        ("mousemove", 2, "t"),
        ("mousedown", 1, "mousedown mouseup"),
        ("mousedown", 2, "mousedown mouseup"),
        ("mouseup", 2, "mousedown mouseup"),
    ] {
        let act = format!("addEventListener('{on}', () => {{ bare(); over() }}, true)");
        let (ads, pages) = a_frame_to_come_under_the_mouse(&act);
        for (s, name) in &pages {
            let of = format!("{on} {count} {name}");
            rig.allowed(s, name).await;
            rig.does("click", json!({ "x": 50, "y": 50, "count": count }))
                .await
                .failed("枠（iframe）");
            let read = rig.does("read", json!({})).await.done();
            assert!(
                read.text.contains(&format!("title: \"{pressed}\"")),
                "{of}: {}",
                read.text
            );
            tokio::time::sleep(HEARD).await;
            let got = ads.asked.lock().unwrap().clone();
            assert!(got.iter().all(|p| p == "/ad"), "{of}: {got:?}");
        }
    }
}

// 13: the frame comes a moment later, whenever that is
#[tokio::test]
async fn a_frame_of_another_site_that_comes_under_the_mouse_meanwhile_is_not_pressed() {
    let Some(rig) = Rig::named().await else { return };
    for on in ["mousemove", "mousedown", "mouseup"] {
        for wait in [0, 3, 10] {
            let act = format!("addEventListener('{on}', () => setTimeout(over, {wait}), true)");
            let (ads, pages) = a_frame_to_come_under_the_mouse(&act);
            for (s, name) in &pages {
                rig.allowed(s, name).await;
                // It is pressed, or refused: that is as fast as the page was.
                rig.does("click", json!({ "x": 50, "y": 50, "count": 2 })).await;
                tokio::time::sleep(HEARD).await;
                let got = ads.asked.lock().unwrap().clone();
                assert!(got.iter().all(|p| p == "/ad"), "{on} {wait} {name}: {got:?}");
            }
        }
    }
}

// 13: where no frame comes, a double click is what it was, and the frames are left as they were
#[tokio::test]
async fn a_double_click_beside_a_frame_of_another_site_is_whole_and_leaves_the_frame_as_it_was() {
    let (_ads, pages) = a_frame_to_come_under_the_mouse("");
    let Some(rig) = Rig::named().await else { return };
    for (s, name) in &pages {
        rig.allowed(s, name).await;
        let at = json!({ "x": 50, "y": 50, "count": 2 });
        let clicked = rig.does("click", at).await.done();
        let whole = "title: \"mousedown mouseup mousedown mouseup dblclick\"";
        assert!(clicked.text.contains(whole), "{name}: {}", clicked.text);
        let typed = rig.does("key", json!({ "keys": "x" })).await.done();
        assert!(typed.text.contains("title: \"style null\""), "{name}: {}", typed.text);
    }
}

// 14
#[tokio::test]
async fn a_choice_of_a_select_is_read_and_chosen_without_its_list() {
    let page = "<!doctype html><title>0</title><select aria-label=色 onchange='document.title=value'>
        <option value=r>赤<option value=b>青<option value=k disabled>黒</select>
        <select aria-label=数 multiple><option>一<option>二<option>三</select>";
    let s = site(&[("/", page)]);
    let Some(mut rig) = Rig::page(s.url.clone()).await else {
        return;
    };
    let read = rig.does("read", json!({})).await.done();
    assert!(
        read.text.contains("選べるもの: \"赤\"、\"青\"、\"黒\"（選べない）"),
        "{}",
        read.text
    );
    let colour = read.number("\"色\"");
    let said = rig
        .does("select", json!({ "ref": colour, "options": ["青"] }))
        .await
        .done();
    assert!(said.text.contains("title: \"b\""), "{}", said.text);
    assert_eq!(said.record, format!("選ぶ（{}/） → 済み", s.url));
    for (options, why) in [(json!(["黒"]), "選べません"), (json!(["白"]), "一覧にありません")] {
        rig.does("select", json!({ "ref": colour, "options": options }))
            .await
            .failed(why);
    }
    let many = json!({ "ref": said.number("\"数\""), "options": ["一", "三"] });
    let many = rig.does("select", many).await.done();
    let chosen = many
        .text
        .lines()
        .filter(|l| l.contains("option") && l.contains("選択中"));
    assert_eq!(chosen.count(), 2, "{}", many.text);
    // No app is told of a list.
    while let Ok(m) = rig.got.try_recv() {
        assert!(!matches!(m, DaemonToHub::BrowserSelect { .. }));
    }
}

#[tokio::test]
async fn keys_scrolls_and_the_console_work_and_a_place_off_the_page_is_refused() {
    let page = "<!doctype html><title>0</title><body style='height:5000px'><input autofocus aria-label=欄
        onkeydown='if (event.key == \"Enter\") document.title=\"送った\"'>
        <script>console.error('困った'); onscroll = () => console.log('動いた')</script>";
    let s = site(&[("/", page)]);
    let Some(rig) = Rig::new().await else { return };
    rig.does("open", json!({ "url": s.url })).await.done();
    let typed = json!({ "text": "文字", "enter": true });
    let typed = rig.does("type", typed).await.done();
    assert!(
        typed.text.contains("title: \"送った\"") && typed.text.contains("\"文字\""),
        "{}",
        typed.text
    );
    let key = rig.does("key", json!({ "keys": "Backspace" })).await.done();
    assert!(key.text.contains("値: \"文\""), "{}", key.text);
    assert!(key.record.starts_with("キー Backspace（"), "{}", key.record);
    // A key that types something is not named.
    let key = rig.does("key", json!({ "keys": "q" })).await.done();
    assert!(key.record.starts_with("キー 文字（"), "{}", key.record);
    rig.does("scroll", json!({ "dy": 600 })).await.done();
    let console = rig.does("console", json!({})).await.done();
    assert!(
        console.text.contains("- error \"困った\"") && console.text.contains("- info \"動いた\""),
        "{}",
        console.text
    );
    rig.does("click", json!({ "x": 5000, "y": 10 }))
        .await
        .failed("画面の外");
}

#[tokio::test]
async fn the_view_goes_to_the_agents_tab_unless_the_person_is_at_work_in_theirs() {
    let form = "<!doctype html><title>f</title><input style='position:absolute;left:0;top:0;width:200px;height:30px'>";
    let s = site(&[("/", COUNTER), ("/form", form)]);
    let Some(mut rig) = Rig::page(format!("{}/form", s.url)).await else {
        return;
    };
    let mine = rig.states["v"].tab.clone();
    let new = json!({ "url": s.url, "newTab": true });
    rig.does("open", new.clone()).await.done();
    let shown = rig.state("v", "the agent's tab", |s| s.tab != mine).await;
    assert_eq!(shown.tab, shown.agent.map(|a| a.tab));
    rig.browsers.turn_over("s");
    rig.ask("v", "tab.select", json!({ "tab": mine }));
    rig.state("v", "the person's tab", |s| s.tab == mine && s.agent.is_none())
        .await;
    rig.click(10, 10);
    rig.input("v", json!({ "type": "text", "text": "書いて" }));
    // The agent begins again in its own tab: the person stays, and is told where the agent is.
    rig.does("read", json!({})).await.done();
    let stays = rig.state("v", "the agent", |s| s.agent.is_some()).await;
    assert_eq!(stays.tab, mine);
    assert_ne!(stays.agent.map(|a| a.tab), mine);
    rig.does("open", new).await.done();
    let stays = rig
        .state("v", "another tab of the agent's", |s| s.tabs.len() == 3)
        .await;
    assert_eq!(stays.tab, mine);
}

// What a frame of another site asked for in vain is not told by Chromium's words about it either.
#[tokio::test]
async fn the_console_does_not_tell_the_agent_what_a_frame_of_another_site_asked_for() {
    let ads = site(&[(
        "/ad",
        "<!doctype html><script>console.log('himitsu')</script><img src='/none?himitsu=1'>",
    )]);
    let page = format!(
        "<!doctype html><title>p</title><p>本文</p><img src='/lost?mine=1'><iframe src='{}/ad'></iframe>",
        ads.at("b.same.test")
    );
    let s = site(&[("/", &page)]);
    let Some(rig) = Rig::named().await else { return };
    let call = rig.call("open", json!({ "url": s.at("a.same.test") }));
    let (id, _) = rig.asked().await;
    rig.answers(&id, Decision::Allow, None).await;
    call.await.unwrap().done();
    let console = rig.does("console", json!({})).await.done();
    assert!(console.text.contains("/lost?mine=1"), "{}", console.text);
    assert!(!console.text.contains("himitsu"), "{}", console.text);
}
