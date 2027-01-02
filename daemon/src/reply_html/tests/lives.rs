// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How long the views and their Chromium go on, and what ends them.
use super::*;

const BUTTON: &str =
    "<!doctype html><body style='background:#f00; height:300px' onclick=\"document.body.style.background = '#00f'\">";

// 13
#[tokio::test]
async fn a_page_that_asks_opens_or_never_ends_holds_up_no_other() {
    let Some(mut rig) = Rig::new().await else { return };
    let asking = format!(
        "<!doctype html><body><input type=file id=f><a id=d download href='data:,x'></a><script>onclick = () => {{
            const said = [alert('a'), confirm('b'), prompt('c')];
            const w = open('about:blank'); f.click(); d.click(); print();
            navigator.geolocation.getCurrentPosition(() => {{}}, (e) => {{ {} }});
        }}</script>",
        say("said.map(String).join() + ' ' + (w === null || w.closed) + ' ' + e.code")
    );
    let endless = "<!doctype html><body style='height:300px' onclick='for (;;);'>";
    for (view, html) in [("asks", asking.as_str()), ("endless", endless), ("v", BUTTON)] {
        let ticket = rig.ticket(html);
        rig.open(view, &ticket).await;
    }
    rig.click("endless", 50.0, 50.0);
    rig.click("asks", 300.0, 300.0);
    let started = Instant::now();
    rig.click("v", 50.0, 50.0);
    rig.until("v", "the press", |s| is(s, 50.0, 50.0, BLUE)).await;
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    rig.says("asks", "it goes on", |t| {
        t.starts_with("undefined,false,null ") && t.ends_with(" 1")
    })
    .await;

    let seen = rig
        .until("endless", "that it hangs", |s| s.shown().error.is_some())
        .await;
    let error = seen.shown().error.clone().unwrap();
    assert_eq!(error.kind, HtmlPageErrorKind::Hung, "{}", error.text);
    assert_eq!(rig.seen["v"].shown().error, None);
    rig.ask("endless", "reload", json!({ "page": "p1" }));
    rig.until("endless", "the page again", |s| {
        s.loaded() && s.shown().error.is_none() && s.shown().height.is_some()
    })
    .await;
}

async fn why_not(find: FindFn) -> (Reason, String) {
    let mut rig = Rig::over(With {
        find,
        ..With::default()
    });
    let ticket = rig.ticket("<p>x");
    rig.open_as("v", &ticket, json!({}));
    let seen = rig.until("v", "why not", |s| s.closed.is_some()).await;
    // Its data is not left behind.
    rig.htmls.stop_all().await;
    assert_eq!(rig.kept("chromium"), Vec::<PathBuf>::new());
    (seen.closed.unwrap(), seen.why)
}

// 14
#[tokio::test]
async fn why_it_is_not_shown_is_told() {
    let (reason, why) = why_not(Box::new(|| None)).await;
    assert_eq!(reason, Reason::Missing);
    assert!(why.contains("Chromium がありません"), "{why}");
    let (reason, why) = why_not(Box::new(|| Some("/nonexistent/chrome".into()))).await;
    assert_eq!(reason, Reason::Failed);
    assert!(why.contains("起動できませんでした"), "{why}");
    let rig = Rig::over(With::default());
    rig.write("big.html", vec![b' '; 10 * 1024 * 1024 + 1]);
    let e = rig.htmls.put("s", rig.work.path(), "big.html").err().unwrap();
    assert!(e.contains("大きすぎます"), "{e}");
}

// 14
#[tokio::test]
async fn a_chromium_that_ends_by_itself_ends_the_views_and_another_starts() {
    let Some(mut rig) = Rig::page(BUTTON).await else { return };
    for p in rig.processes() {
        // SAFETY: a signal to the processes that this test started.
        unsafe { libc::kill(p, libc::SIGKILL) };
    }
    let seen = rig.until("v", "the end", |s| s.closed.is_some()).await;
    assert_eq!(seen.closed, Some(Reason::Failed), "{}", seen.why);
    let ticket = rig.ticket(BUTTON);
    rig.open("v", &ticket).await;
    rig.until("v", "the page", |s| is(s, 50.0, 50.0, RED)).await;
}

// 15
#[tokio::test]
async fn a_session_that_is_over_takes_its_html_and_its_chromium_with_it() {
    let Some(mut rig) = Rig::page(BUTTON).await else { return };
    let forked = rig.ticket("<p>x");
    rig.htmls.fork("s", "fork");
    let own = rig.ticket("<p>y");
    assert_eq!((rig.kept("tickets").len(), rig.kept("chromium").len()), (3, 1));
    assert!(!rig.processes().is_empty());
    rig.htmls.remove("s").await;
    let seen = rig.until("v", "the end", |s| s.closed.is_some()).await;
    assert_eq!(seen.closed, Some(Reason::NoSession));
    assert_eq!(rig.processes(), Vec::<i32>::new());
    assert_eq!(rig.kept("chromium"), Vec::<PathBuf>::new());
    // What the fork has stays, until it is over too.
    let left: Vec<_> = rig
        .kept("tickets")
        .iter()
        .map(|p| p.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(left.len(), 2);
    assert!(
        left.iter().any(|l| *l == *forked) && !left.iter().any(|l| *l == *own),
        "{left:?}"
    );
    rig.htmls.remove("fork").await;
    assert_eq!(rig.kept("tickets"), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn chromium_ends_once_nobody_has_a_view() {
    let Some(mut rig) = Rig::page(BUTTON).await else { return };
    let ticket = rig.ticket(BUTTON);
    rig.open("w", &ticket).await;
    rig.ask("v", "close", json!({}));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!rig.processes().is_empty());
    // As when the connection to the Gasho server ends.
    rig.htmls.close_views();
    let end = Instant::now() + WAIT;
    while !rig.processes().is_empty() || !rig.kept("chromium").is_empty() {
        assert!(Instant::now() < end, "it goes on: {:?}", rig.processes());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    rig.open("v", &ticket).await;
}

#[tokio::test]
async fn a_view_that_is_not_seen_gives_its_place_and_ends_in_time() {
    let with = |views, idle| With {
        limits: Limits {
            views,
            idle,
            ..Limits::default()
        },
        ..With::default()
    };
    let Some(mut rig) = Rig::with(with(2, Duration::from_secs(600))).await else {
        return;
    };
    let ticket = rig.ticket(BUTTON);
    for v in ["typed", "looked"] {
        rig.open(v, &ticket).await;
    }
    // Both are seen: there is no place.
    rig.open_as("more", &ticket, json!({}));
    let seen = rig.until("more", "the refusal", |s| s.closed.is_some()).await;
    assert_eq!(seen.closed, Some(Reason::Limit), "{}", seen.why);
    // Hidden before the other, but pressed.
    rig.click("typed", 50.0, 50.0);
    for v in ["typed", "looked"] {
        rig.ask(v, "show", json!({ "shown": false }));
    }
    rig.settle().await;
    rig.open("more", &ticket).await;
    let seen = rig.until("looked", "its end", |s| s.closed.is_some()).await;
    assert_eq!(seen.closed, Some(Reason::Idle));
    assert_eq!(rig.seen["typed"].closed, None);
    drop(rig);

    let Some(mut rig) = Rig::with(with(2, Duration::from_millis(500))).await else {
        return;
    };
    let ticket = rig.ticket(BUTTON);
    rig.open("v", &ticket).await;
    rig.ask("v", "show", json!({ "shown": true }));
    let seen = rig.until("v", "its end", |s| s.closed.is_some()).await;
    assert_eq!(seen.closed, Some(Reason::Idle));
}

/// How much memory a number of pages takes, and how long until the last is there. Not a test: it holds nothing to a
/// number. `cargo test -- --ignored --nocapture how_much` tells them (docs/reply-html.md has what it told).
#[tokio::test]
#[ignore = "measures"]
async fn how_much_the_pages_take() {
    let mut rows = String::new();
    for n in 0..300 {
        rows += &format!(
            "<tr><td>{n}<td><input value={n}><td><svg width=40 height=10><rect width={} height=10 /></svg>",
            n % 40
        );
    }
    let html =
        format!("<!doctype html><title>表</title><body><table>{rows}</table><canvas width=600 height=300></canvas>");
    for count in [1, 5, 10] {
        let mut rig = Rig::with(With::default()).await.unwrap();
        let ticket = rig.ticket(&html);
        let started = Instant::now();
        for n in 0..count {
            rig.open_as(&format!("v{n}"), &ticket, json!({}));
        }
        let mut first = None;
        for n in 0..count {
            rig.until(&format!("v{n}"), "a picture", |s| s.last.is_some()).await;
            first.get_or_insert(started.elapsed());
        }
        let all = started.elapsed();
        rig.settle().await;
        // The proportional memory: what the processes share is counted once.
        let group = rig.processes()[0];
        let mut memory = 0;
        for p in std::fs::read_dir("/proc").unwrap().flatten() {
            let read = |f: &str| std::fs::read_to_string(p.path().join(f)).unwrap_or_default();
            let stat = read("stat");
            let of = stat
                .rsplit(") ")
                .next()
                .and_then(|s| s.split(' ').nth(2)?.parse::<i32>().ok());
            if of == Some(group) {
                let pss = read("smaps_rollup");
                let pss = pss.lines().find_map(|l| {
                    l.strip_prefix("Pss:")?
                        .trim()
                        .strip_suffix(" kB")?
                        .trim()
                        .parse::<u64>()
                        .ok()
                });
                memory += pss.unwrap_or(0);
            }
        }
        println!("{count} views: first {first:?}, all {all:?}, {} MB", memory / 1024);
    }
}
