// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What an app is given of a page, and what the page is given of the person.
use super::*;

fn frames(messages: &[DaemonToHub]) -> usize {
    messages
        .iter()
        .filter(|m| matches!(m, DaemonToHub::HtmlFrame { .. }))
        .count()
}

// 1
#[tokio::test]
async fn a_ticket_opens_and_the_page_answers_what_is_pressed_and_typed() {
    let html = "<!doctype html><title>返済の計算</title><style>
        body { margin: 0; background: #fff } #tall { height: 1500px }
        button, input { position: absolute; left: 0; border: 0; padding: 0; margin: 0; outline: 0 }
        button { top: 0; width: 200px; height: 100px; background: #f00 }
        input { top: 200px; width: 300px; height: 40px }</style>
        <div id=tall></div>
        <button onclick=\"this.style.background = '#00f'; tall.style.height = '2500px'\"></button>
        <input oninput=\"document.body.style.background = value === 'あa' ? '#0f0' : '#fff'\">";
    let Some(mut rig) = Rig::page(html).await else { return };
    let seen = rig.until("v", "the picture", |s| is(s, 100.0, 50.0, RED)).await;
    let page = seen.shown();
    assert_eq!(
        (page.title.as_str(), page.height, page.cut),
        ("返済の計算", Some(1500.0), None)
    );
    // A single file has no place in a folder.
    assert_eq!(page.file, None);
    let p = seen.last.unwrap();
    assert_eq!((p.layout, p.size, p.top, p.css), (1, (700, 400), 0.0, (700.0, 400.0)));

    rig.click("v", 100.0, 50.0);
    rig.until("v", "the press", |s| {
        is(s, 100.0, 50.0, BLUE) && s.shown().height == Some(2500.0)
    })
    .await;

    rig.click("v", 100.0, 220.0);
    let caret = rig
        .first("html.focus", |m| match m {
            DaemonToHub::HtmlFocus {
                editable: true, rect, ..
            } => rect.clone(),
            _ => None,
        })
        .await;
    assert!((200.0..240.0).contains(&caret.y), "{caret:?}");
    rig.input("v", json!({ "type": "text", "text": "あ" }));
    rig.input(
        "v",
        json!({ "type": "key", "action": "down", "key": "a", "code": "KeyA", "text": "a" }),
    );
    rig.input(
        "v",
        json!({ "type": "key", "action": "up", "key": "a", "code": "KeyA" }),
    );
    rig.until("v", "what was typed", |s| is(s, 650.0, 350.0, GREEN)).await;
}

/// 30 stripes of 100 px, each with an ID of its number and a red of its own; a key toggles one to blue.
const STRIPES: &str = "<!doctype html><title>縞</title><style>body { margin: 0 } div { height: 100px }</style><script>
    for (let n = 0; n < 30; n++) {
        document.write(`<div id=s${n} style='background: rgb(${n * 8}, 0, 0)'></div>`);
    }
    const toggle = { a: s1, b: s11, c: s13 };
    onkeydown = (e) => {
        const s = toggle[e.key]?.style;
        if (!s) return;
        s.backgroundColor = s.backgroundColor === 'rgb(0, 0, 255)' ? 'rgb(0, 255, 0)' : 'rgb(0, 0, 255)';
    };
    onclick = (e) => { document.title = 'at ' + e.pageY; SAY };
    </script>";

// 12, and the coordinates of a card
#[tokio::test]
async fn a_card_is_sent_what_is_seen_of_it_when_that_changes() {
    let html = STRIPES.replace("SAY", &say("'at ' + e.pageY"));
    let Some(mut rig) = Rig::page(&html).await else { return };
    let stripe = |n: u8| [n * 8, 0, 0];
    let seen = rig.until("v", "the top", |s| is(s, 50.0, 350.0, stripe(3))).await;
    assert_eq!(seen.shown().height, Some(3000.0));

    rig.ask(
        "v",
        "show",
        json!({ "shown": true, "range": { "top": 1200, "height": 600 } }),
    );
    let seen = rig
        .until("v", "what is seen now", |s| {
            is(s, 50.0, 1250.0, stripe(12)) && is(s, 50.0, 1750.0, stripe(17))
        })
        .await;
    let p = seen.last.unwrap();
    assert!(
        p.top <= 1200.0 && p.top + p.css.1 >= 1800.0 && p.css.1 < 1500.0,
        "{} {:?}",
        p.top,
        p.css
    );
    rig.click("v", 50.0, 1330.0);
    rig.says("v", "where it was pressed", |t| t == "at 1330").await;
    rig.settle().await;

    // Part of what it has already.
    rig.ask(
        "v",
        "show",
        json!({ "shown": true, "range": { "top": 1300, "height": 200 } }),
    );
    assert_eq!(frames(&rig.settle().await), 0, "what is seen was sent before");
    // Far away, and in the window but not seen.
    for key in ["a", "b"] {
        rig.key("v", key);
        assert_eq!(frames(&rig.settle().await), 0, "{key}: what changed is not seen");
    }
    rig.key("v", "c");
    rig.until("v", "what is seen changed", |s| is(s, 50.0, 1350.0, BLUE))
        .await;
    rig.settle().await;
    assert_eq!(frames(&rig.settle().await), 0, "nothing changed");

    // Nobody sees it.
    for hidden in [
        json!({ "shown": false, "range": { "top": 1300, "height": 200 } }),
        json!({ "shown": true }),
    ] {
        rig.ask("v", "show", hidden);
        rig.key("v", "c");
        assert_eq!(frames(&rig.settle().await), 0, "nobody sees it");
    }
    // The picture of now, though nothing changes any more.
    rig.ask(
        "v",
        "show",
        json!({ "shown": true, "range": { "top": 1300, "height": 200 } }),
    );
    rig.first("the picture of now", |m| {
        matches!(m, DaemonToHub::HtmlFrame { .. }).then_some(())
    })
    .await;
    rig.until("v", "the picture of now", |s| is(s, 50.0, 1350.0, BLUE))
        .await;
}

// 12
#[tokio::test]
async fn no_more_pictures_go_than_are_taken() {
    let html = "<!doctype html><body><script>let n = 0;
        setInterval(() => { document.body.style.background = `hsl(${n++ * 20}, 90%, 50%)`; }, 30)</script>";
    let Some(mut rig) = Rig::new().await else { return };
    rig.acks = false;
    let ticket = rig.ticket(html);
    rig.open("v", &ticket).await;
    rig.until("v", "three pictures", |s| s.pictures == 3).await;
    let end = Instant::now() + QUIET;
    while rig.next(end.saturating_duration_since(Instant::now())).await.is_some() {}
    assert_eq!(rig.seen["v"].pictures, 3);
    rig.ask("v", "frame.ack", json!({ "seq": 1 }));
    rig.until("v", "one more", |s| s.pictures == 4).await;
}

// 2, and the links from page to page
#[tokio::test]
async fn a_folder_is_shown_page_by_page() {
    let Some(mut rig) = Rig::new().await else { return };
    let link = "<a href='02.html#part' style='position:absolute;inset:0;background:#f00'></a>";
    rig.write("b/index.html", "<title>枠</title><body style='background:#ff0'>");
    rig.write(
        "b/views.json",
        r#"{ "views": [{ "id": "a", "file": "01.html", "label": "概要" }, { "id": "b", "file": "02.html" }] }"#,
    );
    rig.write(
        "b/views/01.html",
        format!("<!doctype html><title>t1</title><body>{link}<script>onkeydown = () => {{ document.body.dataset.n = 1; {} }}</script>", say("'kept'")),
    );
    rig.write(
        "b/views/02.html",
        "<!doctype html><title>二つめ</title><body style='margin:0;background:#00f'><div style='height:1900px'></div>
        <div id=part style='height:500px'></div>",
    );
    let ticket = rig.put("b");
    let seen = rig.open("v", &ticket).await;
    let pages: Vec<_> = seen
        .pages
        .iter()
        .map(|p| (p.title.as_str(), p.file.as_deref()))
        .collect();
    assert_eq!(
        pages,
        [("概要", Some("views/01.html")), ("二つめ", Some("views/02.html"))]
    );
    rig.until("v", "the first page", |s| is(s, 50.0, 50.0, RED)).await;
    rig.key("v", "x");
    rig.says("v", "what was done in it", |t| t == "kept").await;

    let (one, two) = (seen.pages[0].id.clone(), seen.pages[1].id.clone());
    rig.ask("v", "page.select", json!({ "page": two }));
    rig.until("v", "the second page", |s| s.page == two && is(s, 50.0, 50.0, BLUE))
        .await;
    assert_eq!(rig.seen["v"].last.as_ref().unwrap().page, two);
    rig.ask("v", "page.select", json!({ "page": one }));
    rig.until("v", "the first page again", |s| s.page == one && is(s, 50.0, 50.0, RED))
        .await;
    assert_eq!(rig.selection("v").await, "kept");

    // The link shows the other, at the part it names.
    rig.click("v", 300.0, 300.0);
    let (page, at) = rig
        .first("html.reveal", |m| match m {
            DaemonToHub::HtmlReveal { page, rect, .. } => Some((page.clone(), rect.clone())),
            _ => None,
        })
        .await;
    assert_eq!((&page, at.y), (&two, 1900.0));
    assert_eq!(rig.seen["v"].page, two);
    assert_eq!(
        rig.seen["v"].blocked.len(),
        0,
        "a link within the ticket is not stopped"
    );

    rig.ask("v", "page.select", json!({ "page": "p9" }));
    let refused = rig
        .first("html.refused", |m| match m {
            DaemonToHub::HtmlRefused { message, .. } => Some(message.clone()),
            _ => None,
        })
        .await;
    assert_eq!(refused, "html.page.select");
}

// A page neither moves the conversation nor changes the page by itself; at a press it does, once.
#[tokio::test]
async fn a_page_shows_a_place_only_when_the_person_did_something() {
    let Some(mut rig) = Rig::new().await else { return };
    rig.write("b/02.html", "<title>two</title>");
    rig.write(
        "b/index.html",
        "<!doctype html><title>one</title><body style='margin:0'><div style='height:2000px'></div><p id=far>x</p>
        <script>onload = () => { far.scrollIntoView(); setTimeout(() => { location.href = '02.html'; }, 100); };
        onclick = () => { for (let n = 0; n < 5; n++) setTimeout(() => far.scrollIntoView({ behavior: 'smooth' }), n * 50); };</script>",
    );
    let ticket = rig.put("b");
    let seen = rig.open("v", &ticket).await;
    let reveals = |m: &[DaemonToHub]| m.iter().filter(|m| matches!(m, DaemonToHub::HtmlReveal { .. })).count();
    assert_eq!(reveals(&rig.settle().await), 0);
    assert_eq!(rig.seen["v"].page, seen.pages[0].id);
    rig.click("v", 10.0, 10.0);
    let mut after = Vec::new();
    let end = Instant::now() + Duration::from_secs(3);
    while let Some(m) = rig.next(end.saturating_duration_since(Instant::now())).await {
        after.push(m);
    }
    assert_eq!(reveals(&after), 1, "{after:?}");
    // What is shown stays where it was.
    assert_eq!(rig.seen["v"].last.as_ref().unwrap().top, 0.0);
}

#[tokio::test]
async fn a_view_goes_on_as_it_was_in_the_panel_and_back() {
    let html = format!(
        "<!doctype html><body style='margin:0'><div style='height:1000px;background:#f00'></div>
        <div style='height:1000px;background:#00f'></div>
        <script>onkeydown = () => {}</script>",
        say("'kept'")
    );
    let Some(mut rig) = Rig::page(&html).await else { return };
    rig.key("v", "x");
    rig.says("v", "what was done", |t| t == "kept").await;
    rig.ask(
        "v",
        "layout",
        json!({ "layout": 2, "place": "panel", "width": 500, "height": 300, "scale": 1 }),
    );
    let seen = rig
        .until("v", "the panel", |s| {
            s.last
                .as_ref()
                .is_some_and(|p| p.layout == 2 && p.css == (500.0, 300.0))
        })
        .await;
    assert_eq!(seen.last.unwrap().top, 0.0);
    // There the page scrolls by itself.
    rig.input(
        "v",
        json!({ "type": "wheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": 1200 }),
    );
    rig.until("v", "the wheel", |s| is(s, 100.0, 100.0, BLUE)).await;
    assert_eq!(rig.seen["v"].last.as_ref().unwrap().top, 0.0);
    rig.ask(
        "v",
        "layout",
        json!({ "layout": 3, "place": "card", "width": 700, "height": 400, "scale": 1,
            "range": { "top": 0, "height": 400 } }),
    );
    rig.until("v", "the card", |s| {
        s.last.as_ref().is_some_and(|p| p.layout == 3) && is(s, 100.0, 100.0, RED)
    })
    .await;
    // In a card a wheel is the conversation's.
    rig.input(
        "v",
        json!({ "type": "wheel", "x": 100, "y": 100, "deltaX": 0, "deltaY": 1200 }),
    );
    assert_eq!(frames(&rig.settle().await), 0);
    assert_eq!(rig.selection("v").await, "kept");
}

#[tokio::test]
async fn a_page_answers_the_theme_and_says_that_it_does() {
    let Some(mut rig) = Rig::new().await else { return };
    let ticket = rig.ticket(
        "<!doctype html><style>body { background: #fff } @media (prefers-color-scheme: dark) { body { background: #00f } }</style>",
    );
    let seen = rig.open("v", &ticket).await;
    assert_eq!(seen.shown().themed, Some(true));
    rig.until("v", "the dark", |s| is(s, 50.0, 50.0, BLUE)).await;
    rig.ask("v", "theme", json!({ "theme": "light" }));
    rig.until("v", "the light", |s| is(s, 50.0, 50.0, WHITE)).await;
}

// 11, and the source: both are of the time when it was put in the reply
#[tokio::test]
async fn a_page_stays_as_it_was_when_it_was_put_in_the_reply() {
    let Some(mut rig) = Rig::new().await else { return };
    let first = "<!doctype html><title>はじめ</title><body style='background:#f00'>";
    let ticket = rig.ticket(first);
    rig.write("page.html", "<title>あと</title><body style='background:#00f'>");
    let seen = rig.open("v", &ticket).await;
    assert_eq!(seen.shown().title, "はじめ");
    rig.until("v", "as it was", |s| is(s, 50.0, 50.0, RED)).await;
    std::fs::remove_file(rig.work.path().join("page.html")).unwrap();
    rig.ask("v", "reload", json!({ "page": "p1" }));
    rig.until("v", "as it was", |s| s.loaded() && is(s, 50.0, 50.0, RED))
        .await;
    rig.ask(
        "v",
        "source.get",
        json!({ "requestId": "r", "page": "p1", "offset": 0 }),
    );
    let source = rig
        .first("html.source", |m| match m {
            DaemonToHub::HtmlSource {
                text,
                size,
                next,
                error,
                ..
            } => Some((text.clone(), size.0, *next, error.clone())),
            _ => None,
        })
        .await;
    assert_eq!(source, (first.to_string(), first.len() as i64, None, None));
}

#[tokio::test]
async fn the_list_of_a_select_is_the_apps_to_show() {
    let html = format!(
        "<!doctype html><body style='margin:0'><div style='height:900px'></div>
        <select style='display:block;width:200px;height:40px'><option>甲<option disabled>乙<option>丙</select>
        <script>onchange = (e) => {}</script>",
        say("'chose ' + e.target.value")
    );
    let Some(mut rig) = Rig::page(&html).await else { return };
    rig.ask(
        "v",
        "show",
        json!({ "shown": true, "range": { "top": 700, "height": 240 } }),
    );
    rig.until("v", "the select", |s| {
        s.last.as_ref().is_some_and(|p| p.top + p.css.1 >= 939.0)
    })
    .await;
    rig.click("v", 50.0, 920.0);
    let (id, list) = rig
        .first("html.select", |m| match m {
            DaemonToHub::HtmlSelect { id, list, .. } => Some((id.clone(), list.clone())),
            _ => None,
        })
        .await;
    let list = list.expect("closed");
    assert_eq!((list.options.len(), list.rect.y), (3, 900.0));
    rig.ask("v", "select.choose", json!({ "page": "p1", "id": id, "selected": [2] }));
    rig.says("v", "the choice", |t| t == "chose 丙").await;
}
