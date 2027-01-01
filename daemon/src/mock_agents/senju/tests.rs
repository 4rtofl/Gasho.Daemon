// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

use serde_json::{Value, json};

// The code is read from what `gasho-hub pair` prints (Gasho.Hub's go/internal/app/pair.go): the mocks lean on it.
#[test]
fn the_code_is_read_from_what_gasho_hub_pair_prints() {
    let printed = "registration code: K7QX-2M9D\nvalid until 12/15/2026, 3:04:05 PM (single use)\n- browser: open the screen (gasho-web, http://<this server>:7740) and enter the code\n- working server: curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server http://<this server>:7742 --code <code>\n";
    assert_eq!(code_of(printed).as_deref(), Some("K7QX-2M9D"));
    assert_eq!(code_of("  registration code:   ABC123  \n").as_deref(), Some("ABC123"));
    assert_eq!(code_of("registration code:\n"), None);
    assert_eq!(code_of("error: database is locked\n"), None);
    assert_eq!(code_of(""), None);
}

#[test]
fn the_mocks_are_only_for_a_gasho_server_on_this_machine() {
    assert!(on_this_machine("http://127.0.0.1:7742"));
    assert!(on_this_machine("http://localhost:7742/"));
    assert!(on_this_machine("http://[::1]:7742"));
    assert!(!on_this_machine("http://192.168.1.10:7742"));
    assert!(!on_this_machine("https://gasho.example"));
    assert!(!on_this_machine("not a url"));
    assert_eq!(
        senju_url("http://127.0.0.1:7742").unwrap(),
        "ws://127.0.0.1:7742/ws/senju"
    );
    assert_eq!(senju_url("https://localhost").unwrap(), "wss://localhost/ws/senju");
}

// gasho-hub is the one HUB_ENV names, else the stage's: hub/gasho-hub beside the folder of gasho-daemon.
#[test]
fn gasho_hub_is_found_by_the_variable_or_beside_gasho_daemons_folder_as_the_stage_puts_them() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("daemon").join("gasho-daemon");
    assert_eq!(hub_program(None, Some(&exe)), None);
    assert_eq!(
        hub_program(Some("/x/gasho-hub"), Some(&exe)),
        Some(PathBuf::from("/x/gasho-hub"))
    );
    let hub = dir.path().join("hub").join("gasho-hub");
    std::fs::create_dir_all(hub.parent().unwrap()).unwrap();
    std::fs::write(&hub, "").unwrap();
    assert_eq!(hub_program(None, Some(&exe)), Some(hub.clone()));
    assert_eq!(hub_program(Some(""), Some(&exe)), Some(hub));
    assert_eq!(hub_program(None, None), None);
}

// The names say they are mocks, and the three states are those of the scenarios.
#[test]
fn the_three_mocks_can_be_used_are_stopped_and_wait_for_the_person_and_say_they_are_mocks() {
    let names: Vec<&str> = MOCKS.iter().map(|m| m.name).collect();
    assert_eq!(names, [READY, STOPPED, NEEDS_HUMAN]);
    assert!(names.iter().all(|n| n.starts_with("モックの Senju")));
    let desk = Mutex::new(Desk::default());
    let shot = ScreenCommand::Screenshot { screen: None };
    assert_eq!(
        answer(&MOCKS[1], &desk, &shot).refused.unwrap().kind,
        ScreenRefusalKind::Stopped
    );
    let human = answer(&MOCKS[2], &desk, &shot).refused.unwrap();
    assert_eq!(
        (human.kind, human.reason.as_str()),
        (ScreenRefusalKind::NeedsHuman, NEEDS_HUMAN_TEXT)
    );
    let SenjuToHub::Status {
        stopped,
        needs_human,
        screens,
        ..
    } = status(&MOCKS[2])
    else {
        panic!()
    };
    assert!(!stopped);
    assert_eq!(needs_human.as_deref(), Some(NEEDS_HUMAN_TEXT));
    assert_eq!((screens[0].width.0, screens[0].height.0), (WIDTH, HEIGHT));
    assert!(matches!(status(&MOCKS[1]), SenjuToHub::Status { stopped: true, .. }));
}

fn decoded(i: &ScreenImage) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(&i.data).unwrap()
}

/// The pixels of a PNG that `png` wrote: its width, height and RGB rows.
fn pixels(png: &[u8]) -> (u32, u32, Vec<u8>) {
    use std::io::Read;
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let (mut at, mut idat, mut size) = (8, Vec::new(), (0, 0));
    while at < png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let body = &png[at + 8..at + 8 + len];
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(body);
        assert_eq!(crc.sum().to_be_bytes(), png[at + 8 + len..at + 12 + len]);
        match kind {
            b"IHDR" => {
                size = (
                    u32::from_be_bytes(body[..4].try_into().unwrap()),
                    u32::from_be_bytes(body[4..8].try_into().unwrap()),
                );
                assert_eq!(&body[8..], [8, 2, 0, 0, 0]);
            }
            b"IDAT" => idat.extend_from_slice(body),
            _ => {}
        }
        at += 12 + len;
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).unwrap();
    assert_eq!(raw.len() as u32, size.1 * (size.0 * 3 + 1));
    (size.0, size.1, raw)
}

fn at(raw: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
    let i = (y * (width * 3 + 1) + 1 + x * 3) as usize;
    raw[i..i + 3].try_into().unwrap()
}

// The one that can be used answers with screenshots of its own desktop: a click moves the pointer and presses the
// button, typing fills the field, and a zoom is part of it, larger.
#[test]
fn the_mock_that_can_be_used_draws_its_desktop_and_operations_change_it() {
    let desk = Mutex::new(Desk::default());
    let ready = &MOCKS[0];
    let first = answer(ready, &desk, &ScreenCommand::Screenshot { screen: None });
    let image = first.image.unwrap();
    assert_eq!(
        (image.width.0, image.height.0, image.mime.as_str()),
        (WIDTH, HEIGHT, "image/png")
    );
    let (w, h, raw) = pixels(&decoded(&image));
    assert_eq!((w as i64, h as i64), (WIDTH, HEIGHT));
    let (bx, by) = (BUTTON.0 as u32 + 20, BUTTON.1 as u32 + 10);
    assert_eq!(at(&raw, w, bx, by), BLUE);
    assert_eq!(at(&raw, w, 10, 10), DESKTOP);
    // A click on the button: pressed, and the pointer is there.
    let click = ScreenCommand::Click {
        button: None,
        count: None,
        modifiers: None,
        screen: None,
        screenshot: None,
        x: Int(940),
        y: Int(545),
    };
    let r = answer(ready, &desk, &click);
    assert!(r.text.unwrap().contains("「送る」のボタンが押されました"));
    let (_, _, raw) = pixels(&decoded(&r.image.unwrap()));
    assert_eq!(at(&raw, w, bx, by), GREEN);
    assert_eq!(at(&raw, w, 940, 545), BLACK);
    // Typing fills the field; no screenshot when it is not wanted.
    let typed = answer(
        ready,
        &desk,
        &ScreenCommand::TypeText {
            screenshot: Some(false),
            text: "こんにちは".into(),
        },
    );
    assert_eq!(typed.image, None);
    assert_eq!(typed.text.as_deref(), Some("「こんにちは」を打ちました（モック）。"));
    assert_eq!(desk.lock().unwrap().typed, 5);
    let (_, _, raw) = pixels(&decoded(&shot(&desk.lock().unwrap())));
    assert_eq!(at(&raw, w, FIELD.0 as u32 + 14, FIELD.1 as u32 + 25), INK);
    // A zoom of 320 x 200 is 4 times as large (as much as fits in the screen's size), with the screen's colours.
    let z = answer(
        ready,
        &desk,
        &ScreenCommand::Zoom {
            height: Int(200),
            screen: Some(SCREEN.into()),
            width: Int(320),
            x: Int(0),
            y: Int(0),
        },
    )
    .image
    .unwrap();
    assert_eq!((z.width.0, z.height.0), (1280, 800));
    let (zw, _, raw) = pixels(&decoded(&z));
    assert_eq!(at(&raw, zw, 20, 20), DESKTOP);
    // Out of the screen, or another screen: refused, with why.
    let outside = ScreenCommand::Move {
        screen: None,
        screenshot: None,
        x: Int(WIDTH),
        y: Int(0),
    };
    assert_eq!(
        answer(ready, &desk, &outside).refused.unwrap().kind,
        ScreenRefusalKind::Failed
    );
    let other = ScreenCommand::Screenshot {
        screen: Some("2".into()),
    };
    assert!(answer(ready, &desk, &other).refused.unwrap().reason.contains(SCREEN));
}

// The registrations are kept by name, one each, and one taken away goes.
#[test]
fn the_registrations_are_kept_by_name_in_the_mocks_folder() {
    let dir = tempfile::tempdir().unwrap();
    let r = |name: &str, id: &str| Registered {
        name: name.into(),
        device_id: id.into(),
        token: format!("t-{id}"),
    };
    keep(dir.path(), Some(r(READY, "a")), READY);
    keep(dir.path(), Some(r(STOPPED, "b")), STOPPED);
    keep(dir.path(), Some(r(READY, "c")), READY);
    assert_eq!(registered(dir.path(), READY), Some(r(READY, "c")));
    assert_eq!(registered(dir.path(), STOPPED), Some(r(STOPPED, "b")));
    keep(dir.path(), None, READY);
    assert_eq!(registered(dir.path(), READY), None);
    assert_eq!(load(dir.path()).len(), 1);
    // Why there are none, for the mock agents to say.
    assert_eq!(missing_reason(dir.path()), None);
    missing(dir.path(), Some("gasho-hub が見つからない"));
    assert_eq!(missing_reason(dir.path()).as_deref(), Some("gasho-hub が見つからない"));
    missing(dir.path(), None);
    assert_eq!(missing_reason(dir.path()), None);
}

// A connection speaks /ws/senju as a gasho-senju does: hello with its device and token, its status after welcome,
// and screen.result for each screen.request; it ends with the close code. The file that says why there is none goes
// once it is connected.
#[tokio::test]
async fn a_mock_says_hello_its_status_after_welcome_and_answers_screen_requests() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws/senju", listener.local_addr().unwrap());
    let heard = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let mut heard: Vec<Value> = Vec::new();
        // hello
        let Some(Ok(Message::Text(t))) = ws.next().await else {
            panic!()
        };
        heard.push(serde_json::from_str(&t).unwrap());
        ws.send(Message::text(r#"{"type":"welcome"}"#)).await.unwrap();
        let Some(Ok(Message::Text(t))) = ws.next().await else {
            panic!()
        };
        heard.push(serde_json::from_str(&t).unwrap());
        let request = json!({ "type": "screen.request", "requestId": "r1",
                              "session": { "machine": "m", "sessionId": "s" },
                              "command": { "type": "screenshot" } });
        ws.send(Message::text(request.to_string())).await.unwrap();
        let Some(Ok(Message::Text(t))) = ws.next().await else {
            panic!()
        };
        heard.push(serde_json::from_str(&t).unwrap());
        ws.close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: SENJU_OFF.into(),
            reason: "off".into(),
        }))
        .await
        .unwrap();
        while ws.next().await.is_some() {}
        heard
    });
    let home = tempfile::tempdir().unwrap();
    missing(home.path(), Some("まだ"));
    let r = Registered {
        name: READY.into(),
        device_id: "dev-1".into(),
        token: "tok-1".into(),
    };
    let desk = Mutex::new(Desk::default());
    let mut wait = MOST_WAIT;
    let close = connect(&MOCKS[0], home.path(), &r, &url, &desk, &mut wait).await;
    assert_eq!(close, Some(SENJU_OFF));
    assert_eq!(wait, FIRST_WAIT);
    assert_eq!(missing_reason(home.path()), None);
    let heard = heard.await.unwrap();
    assert_eq!(
        heard[0],
        json!({ "type": "hello", "deviceId": "dev-1", "token": "tok-1", "senjuVersion": VERSION, "platform": "x11" })
    );
    assert_eq!(heard[1]["type"], "status");
    assert_eq!(heard[1]["stopped"], false);
    assert_eq!(heard[1]["screens"][0]["id"], SCREEN);
    assert_eq!(heard[2]["type"], "screen.result");
    assert_eq!(heard[2]["requestId"], "r1");
    assert_eq!(heard[2]["result"]["image"]["width"], WIDTH);
    assert_eq!(heard[2]["result"]["image"]["mime"], "image/png");
}

/// Runs the mock that can be used against the Gasho server at `server`, with a `gasho-hub` that is the sh script
/// `script`, until it says it could not register: the program, and what the mocks' folder says.
#[cfg(unix)]
async fn not_registered(server: &str, script: &str) -> (PathBuf, String) {
    let dir = tempfile::tempdir().unwrap();
    let (home, hub) = (dir.path().to_path_buf(), dir.path().join("gasho-hub"));
    crate::util::write_program(&hub, &format!("#!/bin/sh\n{script}\n"));
    let (h, s, program) = (home.clone(), server.to_string(), hub.clone());
    let mock = tokio::spawn(async move { run(&MOCKS[0], &h, &s, &program).await });
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let why = loop {
        if let Some(why) = missing_reason(&home) {
            break why;
        }
        assert!(std::time::Instant::now() < end, "it did not say why");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    mock.abort();
    (hub, why)
}

// 4rtofl/Gasho.Daemon#637
#[cfg(unix)]
#[tokio::test]
async fn why_a_mock_is_not_registered_is_told_whole_to_the_person_and_by_its_codes_in_the_files_of_the_log() {
    let line = |why: &str| format!("mock senju: could not register {READY}: {why}");
    let told = |why: &str| format!("{READY}を Gasho サーバーに登録できませんでした：{why}");
    // gasho-hub gives no code.
    let script = "echo 'the database of Bellows is locked' >&2; exit 4";
    let (hub, why) = not_registered("http://127.0.0.1:9", script).await;
    let no_code = |said: &str| format!("{} pair gave no code: {said}", hub.display());
    let said = no_code("the database of Bellows is locked");
    assert_eq!(why, told(&said));
    crate::util::assert_logged(&line(&said), &line(&no_code("… (exit code 4)")));

    // The Gasho server does not take it.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut s, _)) = l.accept().await {
            // All of what is asked, a JSON object, before it is answered.
            let mut asked = Vec::new();
            while !asked.ends_with(b"}") && s.read_buf(&mut asked).await.is_ok_and(|n| n > 0) {}
            let body = "no seat for Bellows";
            let head = format!(
                "HTTP/1.1 403 Forbidden\r\ncontent-length: {}\r\nconnection: close",
                body.len()
            );
            let _ = s.write_all(format!("{head}\r\n\r\n{body}").as_bytes()).await;
        }
    });
    let (_, why) = not_registered(&server, "echo 'registration code: K7QX-2M9D'").await;
    let said = "registration failed (403): no seat for Bellows";
    assert_eq!(why, told(said));
    crate::util::assert_logged(&line(said), &line("registration failed (403): …"));
    assert_eq!(crate::util::kept_with("Bellows"), Vec::<String>::new());
}
