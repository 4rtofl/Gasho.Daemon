// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Nothing of a page goes out: what counts is not that a request is refused but that nothing comes to a listener. Every
// way of ways.rs is tried with a listener of its own, for TCP and UDP, and the whole Chromium has one that its names are
// looked up at. The same pages and listeners without the wall show that they would have reached them.
use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};

use super::ways::{WAYS, Way};
use super::*;

/// A place on this machine that keeps what comes to it.
struct Ear {
    port: u16,
    heard: Arc<Mutex<Vec<String>>>,
}

impl Ear {
    fn new() -> Ear {
        let (tcp, udp, port) = loop {
            let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = tcp.local_addr().unwrap().port();
            if let Ok(udp) = UdpSocket::bind(("127.0.0.1", port)) {
                break (tcp, udp, port);
            }
        };
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let six = TcpListener::bind(("::1", port)).ok();
        for listener in [Some(tcp), six].into_iter().flatten() {
            let heard = heard.clone();
            std::thread::spawn(move || {
                for mut c in listener.incoming().flatten() {
                    let heard = heard.clone();
                    let n = {
                        // At once, whatever it says.
                        let mut heard = heard.lock().unwrap();
                        heard.push("tcp".into());
                        heard.len() - 1
                    };
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 200];
                        let _ = c.set_read_timeout(Some(Duration::from_secs(1)));
                        let read = c.read(&mut buf).unwrap_or(0);
                        let line = String::from_utf8_lossy(&buf[..read])
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string();
                        heard.lock().unwrap()[n] = format!("tcp {line:?}");
                        let _ =
                            c.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                    });
                }
            });
        }
        let hears = heard.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2000];
            while let Ok((n, _)) = udp.recv_from(&mut buf) {
                hears.lock().unwrap().push(format!("udp {n} bytes"));
            }
        });
        Ear { port, heard }
    }

    fn heard(&self) -> Vec<String> {
        self.heard.lock().unwrap().clone()
    }
}

/// What came of trying every way.
struct Tried {
    heard: HashMap<&'static str, Vec<String>>,
    /// What came to where the names are looked up.
    names: Vec<String>,
    /// What the person was told of each.
    told: HashMap<&'static str, Vec<HtmlBlocked>>,
}

/// A Chromium looks names up at the given place alone, over HTTPS: a connection there is a name that is looked up. (No
/// test may listen on the port of DNS.)
fn look_up_at(data: &Path, port: u16) {
    let at =
        json!({ "dns_over_https": { "mode": "secure", "templates": format!("https://127.0.0.1:{port}/dns-query") } });
    std::fs::write(data.join("Local State"), at.to_string()).unwrap();
}

/// Lets pages reach this machine without the question that Chrome asks since version 142, which would hide in the
/// control what the wall keeps away. The first ones are those of process.rs, which this takes the place of.
const OPEN: &str = "--disable-features=MediaRouter,Translate,OptimizationHints,LocalNetworkAccessChecks,\
LocalNetworkAccessChecksWebRTC,LocalNetworkAccessChecksWebSockets,LocalNetworkAccessChecksWebTransport";

/// The flags that a policy of who manages the machine goes before: ProxySettings, WebRtcIPHandling.
const TAKEN: &[&str] = &["--proxy-", "--webrtc-ip-", "--force-webrtc-ip-"];

fn walled(wall: Wall, managed: bool, names: u16) -> With {
    With {
        flags: Box::new(move |data| {
            look_up_at(data, names);
            let mut flags = vec![OPEN.to_string()];
            if wall.chromium {
                flags.extend(wall::FLAGS.iter().map(|f| f.to_string()));
            }
            if managed {
                flags.retain(|f| !TAKEN.iter().any(|t| f.starts_with(t)));
                assert_eq!(flags.len(), 2, "{flags:?}");
            }
            flags
        }),
        wall,
        limits: Limits {
            views: 100,
            ..Limits::default()
        },
        ..With::default()
    }
}

async fn try_all(wall: Wall, managed: bool) -> Option<Tried> {
    let names = Ear::new();
    let mut rig = Rig::with(walled(wall, managed, names.port)).await?;
    let mut heard = HashMap::new();
    let mut told = HashMap::new();
    for ways in WAYS.chunks(12) {
        let mut ears = Vec::new();
        for w in ways {
            let ear = Ear::new();
            let fill = |s: &str| {
                let s = s.replace("{H}", &format!("127.0.0.1:{}", ear.port));
                s.replace("{P}", &ear.port.to_string())
            };
            let html = match w.html.contains("<html") {
                true => fill(w.html),
                false => format!("<!doctype html><title>{}</title><body>{}", w.name, fill(w.html)),
            };
            rig.write(&format!("{}/index.html", w.name), html);
            for (file, text) in w.files {
                rig.write(&format!("{}/{file}", w.name), fill(text));
            }
            let ticket = rig.put(w.name);
            rig.open_as(w.name, &ticket, json!({ "place": "panel" }));
            ears.push(ear);
        }
        // Without the wall a page may never be done, or go where it asks to.
        let end = Instant::now() + Duration::from_secs(if wall.chromium { 60 } else { 8 });
        while !ways
            .iter()
            .all(|w| rig.seen.get(w.name).is_some_and(|s| !s.pages.is_empty() && s.loaded()))
        {
            if rig.next(end.saturating_duration_since(Instant::now())).await.is_none() {
                assert!(!wall.chromium, "a page never came: {}", rig.told());
                break;
            }
        }
        // Some do it at a press alone.
        for w in ways {
            rig.click(w.name, 20.0, 20.0);
        }
        let end = Instant::now() + Duration::from_millis(2500);
        while rig.next(end.saturating_duration_since(Instant::now())).await.is_some() {}
        // On a machine that has much to do, some take longer to get where nothing stops them.
        let end = Instant::now() + Duration::from_secs(if wall.chromium { 0 } else { 10 });
        let came = |(w, e): (&Way, &Ear)| {
            let first = if w.name == "rtc_peer" { "udp" } else { "" };
            !w.reaches || e.heard().iter().any(|h| h.starts_with(first))
        };
        while Instant::now() < end && !ways.iter().zip(&ears).all(came) {
            rig.next(Duration::from_millis(200)).await;
        }
        // And some as they go.
        for w in ways {
            rig.ask(w.name, "close", json!({}));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
        for (w, ear) in ways.iter().zip(ears) {
            heard.insert(w.name, ear.heard());
            let blocked = rig.seen.get(w.name).and_then(|s| s.blocked.get("p1"));
            told.insert(w.name, blocked.map(|b| b.1.clone()).unwrap_or_default());
        }
    }
    rig.htmls.stop_all().await;
    Some(Tried {
        heard,
        names: names.heard(),
        told,
    })
}

fn nothing_came(t: &Tried) {
    let came: Vec<_> = t.heard.iter().filter(|(_, h)| !h.is_empty()).collect();
    assert!(came.is_empty(), "these reached a listener: {came:?}");
    assert!(t.names.is_empty(), "names were looked up: {:?}", t.names);
}

// 3 to 6: the listeners, the pages and the ways to them work. Without this the two tests below would say nothing.
#[tokio::test]
async fn without_the_wall_the_same_pages_reach_the_listeners() {
    let wall = Wall {
        headers: false,
        chromium: false,
    };
    let Some(t) = try_all(wall, false).await else { return };
    let silent: Vec<&str> = WAYS
        .iter()
        .filter(|w| w.reaches && t.heard[w.name].is_empty())
        .map(|w| w.name)
        .collect();
    assert!(silent.is_empty(), "these reached nothing: {silent:?}");
    let udp = |name: &str| t.heard[name].iter().any(|h| h.starts_with("udp"));
    assert!(udp("rtc_stun") && udp("rtc_peer"), "{:?}", t.heard["rtc_stun"]);
    assert!(!t.names.is_empty(), "no name was looked up");
}

// 3 to 6, as it is shipped, and 8: the person is told of it
#[tokio::test]
async fn nothing_of_a_page_goes_out() {
    let Some(t) = try_all(Wall::default(), false).await else {
        return;
    };
    nothing_came(&t);
    let wrong: Vec<_> = WAYS
        .iter()
        .filter_map(|w: &Way| Some((w.name, w.told?, &t.told[w.name])))
        .filter(|(_, kind, told)| !told.iter().any(|b| b.kind == *kind))
        .collect();
    assert!(wrong.is_empty(), "not told of as that: {wrong:?}");
    assert!(t.told["baseline"].is_empty(), "{:?}", t.told["baseline"]);
}

// 7
#[tokio::test]
async fn chromium_alone_keeps_a_page_without_the_headers_in() {
    let wall = Wall {
        headers: false,
        chromium: true,
    };
    let Some(t) = try_all(wall, false).await else { return };
    nothing_came(&t);
}

// As where a policy of the machine goes before the flags
#[tokio::test]
async fn a_policy_of_the_machine_lets_nothing_out() {
    let Some(t) = try_all(Wall::default(), true).await else {
        return;
    };
    nothing_came(&t);
}

// 4: a page that wants to go elsewhere stays as it was
#[tokio::test]
async fn a_page_that_goes_elsewhere_stays_as_it_was() {
    let Some(mut rig) = Rig::new().await else { return };
    let ways = [
        ("location", "location.href = URL_", Kind::Navigate),
        ("replace", "location.replace(URL_)", Kind::Navigate),
        (
            "link",
            "Object.assign(document.createElement('a'), { href: URL_ }).click()",
            Kind::Navigate,
        ),
        (
            "form",
            "Object.assign(document.body.appendChild(document.createElement('form')), { action: URL_ }).submit()",
            Kind::Form,
        ),
        (
            "refresh",
            "document.head.appendChild(Object.assign(document.createElement('meta'), { httpEquiv: 'refresh', content: '0;url=' + URL_ }))",
            Kind::Navigate,
        ),
        ("open", "window.open(URL_)", Kind::Navigate),
    ];
    let mut ears = Vec::new();
    for (name, script, _) in ways {
        let ear = Ear::new();
        let html = format!(
            "<!doctype html><body><script>const URL_ = 'http://127.0.0.1:{}/gone?token=1'; {} setTimeout(() => {{ {script} }}, 300)</script>",
            ear.port,
            say(&format!("'still {name}'"))
        );
        let ticket = rig.ticket(&html);
        rig.open(name, &ticket).await;
        ears.push(ear);
    }
    for (name, _, kind) in ways {
        let seen = rig.until(name, "html.blocked", |s| s.blocked.contains_key("p1")).await;
        let (count, targets) = &seen.blocked["p1"];
        assert_eq!((*count, targets[0].kind), (1, kind), "{name}: {targets:?}");
        assert!(targets[0].url.contains("/gone"), "{name}: {targets:?}");
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    for ((name, ..), ear) in ways.iter().zip(&ears) {
        assert_eq!(rig.selection(name).await, format!("still {name}"));
        assert_eq!(rig.seen[*name].shown().error, None, "{name}");
        assert_eq!(ear.heard(), Vec::<String>::new(), "{name}");
    }
}

// 8: each once, by its kind and place, and again from none once the page is read again
#[tokio::test]
async fn what_was_stopped_is_told_with_its_number_and_places() {
    let html = "<!doctype html><body><img src='https://a.invalid/x.png'><script>
        for (let n = 0; n < 5; n++) fetch('https://a.invalid/x.png?n=' + n).catch(() => {});
        for (let n = 0; n < 60; n++) fetch('https://b.invalid/' + n).catch(() => {});
        fetch('missing.json'); fetch('/%2e%2e/%2e%2e/etc/passwd'); new Image().src = 'data:,';</script>";
    let Some(mut rig) = Rig::page(html).await else { return };
    let seen = rig
        .until("v", "all of it", |s| s.blocked.get("p1").is_some_and(|(n, _)| *n >= 62))
        .await;
    let (count, targets) = &seen.blocked["p1"];
    assert_eq!((*count, targets.len()), (62, 50));
    let own = targets.iter().filter(|t| t.url.starts_with("https://a.invalid/"));
    let own: Vec<_> = own.map(|t| (t.kind, t.url.as_str())).collect();
    assert!(own.contains(&(Kind::Load, "https://a.invalid/x.png")), "{own:?}");
    assert_eq!(own.iter().filter(|(k, _)| *k == Kind::Connect).count(), 1, "{own:?}");
    // Not seen, it is told all the same.
    rig.ask("v", "show", json!({ "shown": false }));
    rig.ask("v", "reload", json!({ "page": "p1" }));
    let zero = rig
        .first("none", |m| match m {
            DaemonToHub::HtmlBlocked { count, targets, .. } => Some((count.0, targets.len())),
            _ => None,
        })
        .await;
    assert_eq!(zero, (0, 0));
    rig.until("v", "all of it again", |s| s.blocked["p1"].0 == 62).await;
}

// 10: what a page keeps is seen by no other view, not even of the same ticket, and goes with its own
#[tokio::test]
async fn what_a_page_keeps_is_its_views_alone() {
    let Some(mut rig) = Rig::new().await else { return };
    let html = format!(
        "<!doctype html><body><script>(async () => {{
            const had = [document.cookie, localStorage.getItem('k'), (await caches.keys()).join(), \
                (await indexedDB.databases()).length].join('|');
            document.cookie = 'k=1; max-age=9999; path=/'; localStorage.setItem('k', '1'); await caches.open('k');
            await new Promise(r => {{ indexedDB.open('k').onsuccess = r; }});
            {}
        }})()</script>",
        say("'had ' + had + ' now ' + document.cookie + localStorage.getItem('k')")
    );
    let ticket = rig.ticket(&html);
    let other = rig.ticket(&html);
    for (view, ticket) in [("v", &ticket), ("same", &ticket), ("other", &other)] {
        rig.open(view, ticket).await;
        let said = rig.says(view, "what it had", |t| t.starts_with("had")).await;
        assert_eq!(said, "had |||0 now k=11", "{view}");
    }
    // It is there still when the page is read again, and not once the view was closed.
    rig.ask("v", "reload", json!({ "page": "p1" }));
    rig.says("v", "what it had", |t| t == "had k=1|1|k|1 now k=11").await;
    rig.ask("v", "close", json!({}));
    rig.open("v", &ticket).await;
    rig.says("v", "nothing", |t| t == "had |||0 now k=11").await;
    // Nothing of it is where the sessions' browsers keep theirs.
    assert!(!rig.dir.path().join("browser").exists());
}
